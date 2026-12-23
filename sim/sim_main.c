/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The firmware, run on a host: the configuration the config page writes goes
 * through the board's own handler, the board's own save, a real flash image,
 * and a reboot; a configuration an earlier firmware wrote is carried over; and
 * a mouse report queued on the board comes out of the USB port.
 *
 * What this is not: a model of the RP2040. There is no PIO, no USB stack, no
 * second core. It runs DeskHop's own code against sim_hw.c, so what it proves
 * is that the firmware's own path works end to end, not that Windows agrees.
 */

#include <stdio.h>
#include <string.h>

#include "main.h"
#include "sim_hw.h"
#include "sim_helper.h"

#include "channel_lifecycle.h"
#include "config_legacy.h"
#include "config_store.h"
#include "cursor_trace.h"
#include "dh_crc32.h"
#include "dh_cursor_trace.h"

static device_t *state = &global_state;
static int failures;
static int checks;

static void check(bool ok, const char *what) {
    checks++;
    if (!ok) {
        failures++;
        fprintf(stderr, "FAIL: %s\n", what);
    }
}

/* ================================================== *
 * Booting the board
 * ================================================== */

/* What main() does before its loop, and nothing else: the harness then
   decides what runs and in what order. */
void sim_boot(void) {
    /* Board A: the isolator holds BOARD_A_RX low, so the autoprobe's first
       probe (a pull-up) reads back a mismatch and the firmware calls this
       board OUTPUT_A. Left floating, it would come up as board B. */
    sim_gpio_hold(BOARD_A_RX, false);
    /* A board that has just come out of reset: .bss is zero, the flash is
       whatever the last run left, and the watchdog's scratch registers keep
       their values — that is how this firmware carries "boot into config
       mode" across a reboot. */
    memset(&global_state, 0, sizeof global_state);
    sleep_ms(10);
    initial_setup(state);
    set_active_output(state, OUTPUT_A);
}

/* ================================================== *
 * What the config page does, through the board's handler
 * ================================================== */

static void page_write(uint8_t field, const void *value, uint8_t length) {
    uart_packet_t packet = {.type = SET_VAL_MSG};
    packet.data[0] = field;
    memcpy(&packet.data[1], value, length);
    handle_api_msgs(&packet, state);
}

static void page_write_u16(uint8_t field, uint16_t value) {
    page_write(field, &value, sizeof value);
}

static void page_write_i16(uint8_t field, int16_t value) {
    page_write(field, &value, sizeof value);
}

/* The page asks, the board answers into the vendor HID queue. False when
   nothing came back. */
static bool page_read(uint8_t field, void *value, uint8_t length) {
    hid_generic_pkt_t out;
    while (queue_try_remove(&state->hid_queue_out, &out))
        ;

    uart_packet_t request = {.type = GET_VAL_MSG};
    request.data[0] = field;
    handle_api_msgs(&request, state);

    if (!queue_try_remove(&state->hid_queue_out, &out) || out.type != 0)
        return false;
    /* The answer is a raw packet: preamble, type, the packet's data, checksum. */
    if (out.data[0] != START1 || out.data[1] != START2 || out.data[START_LENGTH] != GET_VAL_MSG)
        return false;
    const uint8_t *data = &out.data[START_LENGTH + TYPE_LENGTH];
    if (data[0] != field)
        return false;
    memcpy(value, &data[1], length);
    return true;
}

/* ================================================== *
 * An older firmware's configuration, sealed with its own layout
 * ================================================== */

/* A stored configuration's own checksum, the way whichever firmware wrote it
   would have left it: over everything before the checksum word. */
static void seal_stored(void *cfg, size_t checksum_offset) {
    const uint32_t checksum = dh_crc32((const uint8_t *)cfg, checksum_offset);
    memcpy((uint8_t *)cfg + checksum_offset, &checksum, sizeof checksum);
}

static void seal_v15(config_v15_t *cfg) {
    const uint32_t checksum = dh_crc32((const uint8_t *)cfg, offsetof(config_v15_t, checksum));
    memcpy((uint8_t *)cfg + offsetof(config_v15_t, checksum), &checksum, sizeof checksum);
}

static void valid_hotkeys(dh_hotkey_t *hotkeys) {
    memset(hotkeys, 0, sizeof(dh_hotkey_t) * DH_HOTKEY_ACTION_COUNT);
    for (unsigned int i = 0; i < DH_HOTKEY_ACTION_COUNT; i++) {
        hotkeys[i].modifier = 0x02;
        hotkeys[i].key_count = 1;
        hotkeys[i].keys[0] = (uint8_t)(0x04 + i);
        hotkeys[i].action_id = (uint8_t)i;
    }
}

/* ================================================== *
 * 1. The page's settings survive a save and a reboot
 * ================================================== */

static void test_settings_round_trip(void) {
    sim_flash_init();
    sim_boot();
    check(state->config.magic_header == CONFIG_MAGIC_HEADER &&
              state->config.version == CURRENT_CONFIG_VERSION,
          "a board with an erased flash boots with the defaults");
    check(state->config.output[0].monitor_size[0].width == 0,
          "and no screen size set, which the board reads as \"work it out from the pointer speed\"");

    /* The config hotkey: the board sets the watchdog scratch and reboots, and
       the next boot comes up in config mode. */
    hid_keyboard_report_t chord = {0};
    config_enable_hotkey_handler(state, &chord);
    check(state->reboot_requested, "the config hotkey asks for a reboot");
    sim_boot();
    check(state->config_mode_active, "and the next boot is in config mode");

    /* The page writes screen 2 of output A: 2560 x 1440, hung 200 pixels up. */
    page_write_u16(170, 2560);
    page_write_u16(171, 1440);
    page_write_i16(194, -200);
    check(state->config.output[0].monitor_size[1].width == 2560 &&
              state->config.output[0].monitor_size[1].height == 1440,
          "the field write lands on this output's second screen");
    check(state->config.output[0].monitor_offset[1] == -200,
          "and a negative offset lands in the signed field");

    uint16_t read_back = 0;
    check(page_read(170, &read_back, sizeof read_back) && read_back == 2560,
          "the page can read the value back out of the board");

    save_config(state);
    const config_t *stored = (const config_t *)(sim_flash() + FLASH_LAYOUT_CONFIG_OFFSET);
    check(config_is_valid(stored), "Save leaves a valid configuration in the flash");
    check(stored->output[0].monitor_size[1].width == 2560 &&
              stored->output[0].monitor_offset[1] == -200,
          "and it is the configuration the page wrote");

    sim_boot();
    check(state->config.output[0].monitor_size[1].width == 2560 &&
              state->config.output[0].monitor_size[1].height == 1440 &&
              state->config.output[0].monitor_offset[1] == -200,
          "a reboot reads the same settings back");
    check(!state->config_mode_active,
          "and the reboot after a Save is an ordinary boot: the chord was what asked for config mode");
}

/* ================================================== *
 * 2. A configuration an earlier firmware wrote is carried over
 * ================================================== */

/*
 * The bytes an older firmware leaves in the flash: its own layout, sealed with
 * its own checksum, in the same sector. Both scenarios below start from this.
 */
static void old_configuration(config_v15_t *old) {
    memset(old, 0, sizeof *old);
    old->magic_header = CONFIG_MAGIC_HEADER;
    old->version = CONFIG_VERSION_V15;
    old->jump_threshold = 1234;
    old->channel_paired = 1;
    old->clip_cap_mb = 25;
    old->led_off_sec = 900;
    old->output[0].monitor_width = 2560;
    old->output[0].monitor_height = 1440;
    old->output[0].screen_count = 4;
    valid_hotkeys(old->hotkeys);
    for (size_t i = 0; i < sizeof old->channel_shared_secret; i++)
        old->channel_shared_secret[i] = (uint8_t)(0x5a + i);
    for (size_t i = 0; i < sizeof old->channel_helper_key_id; i++)
        old->channel_helper_key_id[i] = (uint8_t)(0x21 + i);
    seal_v15(old);
    sim_flash_put(FLASH_LAYOUT_CONFIG_OFFSET, old, sizeof *old);
}

/* Version 16's layout: a monitor size per screen, no offsets, one seam. */
static void old_configuration_v16(config_v16_t *old) {
    memset(old, 0, sizeof *old);
    old->magic_header = CONFIG_MAGIC_HEADER;
    old->version = CONFIG_VERSION_V16;
    old->jump_threshold = 2222;
    old->clip_cap_mb = 42;
    old->led_off_sec = 600;
    old->channel_paired = 1;
    old->output[0].screen_count = 3;
    old->output[0].monitor_size[0].width = 3840; /* the main screen */
    old->output[0].monitor_size[0].height = 2160;
    old->output[0].monitor_size[1].width = 1920; /* a screen it did know about */
    old->output[0].monitor_size[1].height = 1080;
    old->output[1].screen_count = 2;
    old->output[1].monitor_size[0].width = 2560;
    old->output[1].monitor_size[0].height = 1440;
    valid_hotkeys(old->hotkeys);
    seal_stored(old, offsetof(config_v16_t, checksum));
    sim_flash_put(FLASH_LAYOUT_CONFIG_OFFSET, old, sizeof *old);
}

/* Version 17's layout: sizes and offsets, and the seam-alignment switch. */
static void old_configuration_v17(config_v17_t *old) {
    memset(old, 0, sizeof *old);
    old->magic_header = CONFIG_MAGIC_HEADER;
    old->version = CONFIG_VERSION_V17;
    old->jump_threshold = 3333;
    old->clip_cap_mb = 7;
    old->led_off_sec = 300;
    old->channel_paired = 1;
    old->output[0].screen_count = 2;
    old->output[0].monitor_size[0].width = 3440;
    old->output[0].monitor_size[0].height = 1440;
    old->output[0].monitor_size[1].width = 1920;
    old->output[0].monitor_size[1].height = 1200;
    old->output[0].monitor_offset[1] = -120; /* a screen that is not level with the main one */
    old->output[0].border_direction = DH_DIRECTION_RIGHT;
    old->output[1].screen_count = 1;
    old->output[1].monitor_size[0].width = 2560;
    old->output[1].monitor_size[0].height = 1440;
    valid_hotkeys(old->hotkeys);
    seal_stored(old, offsetof(config_v17_t, checksum));
    sim_flash_put(FLASH_LAYOUT_CONFIG_OFFSET, old, sizeof *old);
}

static void test_every_earlier_configuration_is_carried_over(void) {
    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);
    config_v16_t v16;
    old_configuration_v16(&v16);

    sim_boot();
    check(state->config.version == CURRENT_CONFIG_VERSION,
          "a board that came from version 16 runs this firmware's configuration version");
    check(state->config.jump_threshold == 2222 && state->config.clip_cap_mb == 42 &&
              state->config.led_off_sec == 600,
          "version 16's settings are still the settings");
    check(state->config.output[0].screen_count == 3 && state->config.output[1].screen_count == 2,
          "both outputs' screen counts come over from version 16");
    check(state->config.output[0].monitor_size[0].width == 3840 &&
              state->config.output[0].monitor_size[1].width == 1920 &&
              state->config.output[1].monitor_size[0].width == 2560,
          "the per-screen sizes version 16 stored are the per-screen sizes now");
    check(state->config.output[0].monitor_offset[1] == 0,
          "version 16 had no offsets, so its screens start level rather than picked up from nowhere");
    check(state->config.output[0].border_direction_2 == 0 &&
              state->config.output[0].border_screen == 0 &&
              state->config.output[0].border_target_screen == 0,
          "and it knew one seam, so the second one starts as the old single-seam behaviour");

    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);
    config_v17_t v17;
    old_configuration_v17(&v17);

    sim_boot();
    check(state->config.version == CURRENT_CONFIG_VERSION, "a board that came from version 17 runs this version");
    check(state->config.jump_threshold == 3333 && state->config.clip_cap_mb == 7 &&
              state->config.led_off_sec == 300,
          "version 17's settings are still the settings");
    check(state->config.output[0].monitor_offset[1] == -120,
          "an offset that reaches up from the main screen comes over with its sign");
    check(state->config.output[0].monitor_size[1].width == 1920 &&
              state->config.output[0].monitor_size[1].height == 1200,
          "and the size beside it is the one that was stored for that screen");
    check(state->config.output[0].border_direction == DH_DIRECTION_RIGHT,
          "the one seam version 17 had is still that seam");
    check(state->config.output[0].border_direction_2 == 0 && state->config.output[0].border_screen == 0,
          "the second seam is unset, so the board crosses where it used to");
}

/* A configuration sector that matches nothing this firmware knows — erased, or
   a half-written sector from another firmware — must still boot. The path is
   `config_resolve`: stored (no) -> migrated from a layout it names (no) ->
   the defaults compiled into the image. Neither branch reads the sector for
   anything but to reject it, and a boot writes no flash, so what is in the
   sector is left alone until someone saves. */
static void test_a_sector_that_matches_nothing_still_boots(void) {
    struct {
        const char *what;
        int fill;   /* -1 keeps the 0xff an erased sector holds */
    } cases[] = {{"erased", -1}, {"nonsense", 0x5a}};
    for (unsigned int i = 0; i < sizeof cases / sizeof cases[0]; i++) {
        sim_flash_init();
        memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);
        if (cases[i].fill >= 0)
            memset(sim_flash() + FLASH_LAYOUT_CONFIG_OFFSET, cases[i].fill,
                   FLASH_LAYOUT_SECTOR);

        sim_boot();
        check(state->config.version == CURRENT_CONFIG_VERSION,
              "a board whose configuration sector matches no layout still runs this firmware");
        check(state->config.magic_header == CONFIG_MAGIC_HEADER &&
                  state->config.checksum == default_config.checksum,
              "and runs the defaults the image carries, not what the sector said");
        check(memcmp(sim_flash() + FLASH_LAYOUT_CONFIG_OFFSET, &state->config,
                     sizeof(config_t)) != 0,
              "the boot left the configuration sector alone rather than saving over it");
    }
}

static void test_old_configuration_is_carried_over(void) {
    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);

    config_v15_t old;
    old_configuration(&old);
    check(!config_is_valid((const config_t *)(sim_flash() + FLASH_LAYOUT_CONFIG_OFFSET)),
          "an old configuration is not one this firmware can read as its own");

    sim_boot();
    check(state->config.version == CURRENT_CONFIG_VERSION,
          "the board runs with this firmware's configuration version");
    check(state->config.jump_threshold == 1234 && state->config.clip_cap_mb == 25 &&
              state->config.led_off_sec == 900,
          "the settings an earlier firmware stored are still the settings");
    check(state->config.channel_paired == 1 &&
              memcmp(state->config.channel_shared_secret, old.channel_shared_secret,
                     sizeof old.channel_shared_secret) == 0 &&
              memcmp(state->config.channel_helper_key_id, old.channel_helper_key_id,
                     sizeof old.channel_helper_key_id) == 0,
          "the pairing survives the upgrade, so nothing has to be paired again");
    check(state->config.output[0].monitor_size[0].width == 2560 &&
              state->config.output[0].monitor_size[0].height == 1440,
          "the one monitor size earlier firmware had becomes the main screen's");
    check(state->config.output[0].screen_count == 4,
          "and the screen count is carried over");
    check(state->config.output[0].monitor_offset[1] == 0 &&
              state->config.output[0].monitor_size[1].width == 0,
          "screens the old firmware knew nothing about start level and unset");

    check(memcmp(sim_flash() + FLASH_LAYOUT_CONFIG_OFFSET, &old, sizeof old) == 0,
          "the boot carried the settings over in memory and wrote no flash");

    /* The first Save stores the new layout, and after that the board reads it
       as its own. */
    save_config(state);
    check(config_is_valid((const config_t *)(sim_flash() + FLASH_LAYOUT_CONFIG_OFFSET)),
          "the first Save writes a configuration this firmware can read");

    sim_boot();
    check(state->config.jump_threshold == 1234 && state->config.channel_paired == 1,
          "and the boot after that reads it directly");
}

/* ================================================== *
 * 3. A mouse report the board queues comes out of the USB port
 * ================================================== */

static void test_mouse_report_reaches_the_host(void) {
    sim_boot();
    state->tud_connected = true;
    sim_usb_set_mounted(true);
    sim_usb_set_ready(true);
    sim_usb_reset_reports();

    mouse_report_t report = {
        .buttons = 1, .x = 5, .y = -3, .wheel = 0, .pan = 0, .mode = RELATIVE,
    };
    check(queue_try_add(&state->mouse_queue, &report), "a mouse report can be queued on the board");

    process_mouse_queue_task(state);

    uint8_t itf = 0, report_id = 0, data[64];
    uint16_t length = 0;
    check(sim_usb_report_count() == 1, "the board sent exactly one report to the host");
    check(sim_usb_report_get(0, &itf, &report_id, data, &length),
          "and the report can be read back out of the USB port");
    const int16_t dx = (int16_t)(data[1] | (data[2] << 8));
    const int16_t dy = (int16_t)(data[3] | (data[4] << 8));
    check(length == MOUSE_REPORT_LENGTH && data[0] == 1 && dx == 5 && dy == -3,
          "it carries the buttons and the movement that were queued");
    check(queue_is_empty(&state->mouse_queue), "and the board considers it sent");
}

/* ================================================== *
 * 4. The screens the page stored are what a crossing uses
 * ================================================== */

/* Mac A, two screens chained to the right, screen 2 taller than screen 1 and
   hung 200 pixels above it. A quarter of the way down screen 1 is 270 pixels,
   which is 270 + 200 = 470 down screen 2, and 470 of its 1440 is 10696 of
   32768. Two screens of one size level with each other would carry 8192
   across untouched — so the number that lands says which one the board used. */
static void test_crossing_uses_the_stored_screens(void) {
    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);
    sim_boot();

    hid_keyboard_report_t chord = {0};
    config_enable_hotkey_handler(state, &chord);
    check(state->reboot_requested, "the config hotkey asks for a reboot");
    sim_boot();

    uint32_t screens = 2;
    uint8_t os = MACOS, chain = DH_DIRECTION_RIGHT;
    page_write(11, &screens, sizeof screens);
    page_write(16, &os, sizeof os);
    page_write(98, &chain, sizeof chain);
    page_write_u16(165, 1920); /* screen 1, width */
    page_write_u16(166, 1080); /* screen 1, height */
    page_write_u16(170, 1280); /* screen 2, width */
    page_write_u16(171, 1440); /* screen 2, height */
    page_write_i16(194, -200); /* screen 2 hung 200 pixels up */

    save_config(state);
    sim_boot(); /* from the flash, as the board runs after a reboot */

    check(state->config.output[0].screen_count == 2 && state->config.output[0].os == MACOS &&
              state->config.output[0].chain_direction == DH_DIRECTION_RIGHT &&
              state->config.output[0].monitor_size[1].height == 1440 &&
              state->config.output[0].monitor_offset[1] == -200,
          "the board boots with the screens the page stored");

    check(state->board_role == OUTPUT_A, "the booted board is board A");
    state->active_output = 0;
    state->config.output[0].screen_index = 1;
    state->relative_mouse = false;
    state->pointer_x = MAX_SCREEN_COORD - 40;
    state->pointer_y = 8192;
    state->tud_connected = true;
    sim_usb_set_mounted(true);
    sim_usb_set_ready(true);
    sim_usb_reset_reports();

    for (int i = 0; i < 200 && state->config.output[0].screen_index == 1; i++) {
        /* A report fast enough to pass the jump threshold: slow ones clamp at
           the edge and never trip a crossing. */
        mouse_values_t values = {.move_x = 100, .move_y = 0};
        const enum screen_pos_e direction = update_mouse_position(state, &values);
        if (direction != NONE)
            do_screen_switch(state, direction);
    }

    check(state->config.output[0].screen_index == 2, "the pointer crosses onto the second screen");
    check(state->pointer_y == 10696,
          "and lands at the height the two screens' sizes and offset put it at, not 8192");
}

/* ================================================== *
 * 5. Across the seam between the computers, in pixels
 * ================================================== */

/* With the switch on, the cursor lands at the same distance down the other
   computer's screen: 270 pixels down a 1080-high screen (8192) is 270 down a
   1440-high one (6144), instead of the same fraction of it (8192). */
static void cross_to_the_other_computer(int *pointer_y_after, uint8_t *landed_output) {
    state->active_output = 0;
    state->config.output[0].screen_index = 1;
    state->config.output[1].screen_index = 1;
    state->relative_mouse = false;
    state->pointer_x = 40;
    state->pointer_y = 8192;
    state->tud_connected = true;
    sim_usb_set_mounted(true);
    sim_usb_set_ready(true);

    for (int i = 0; i < 50 && state->active_output == 0; i++) {
        mouse_values_t values = {.move_x = -100, .move_y = 0};
        const enum screen_pos_e direction = update_mouse_position(state, &values);
        if (direction != NONE)
            do_screen_switch(state, direction);
    }
    *pointer_y_after = state->pointer_y;
    *landed_output = state->active_output;
}

static void test_seam_pixel_alignment(void) {
    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);
    sim_boot();

    hid_keyboard_report_t chord = {0};
    config_enable_hotkey_handler(state, &chord);
    sim_boot();
    check(state->config_mode_active, "config mode, to set the screens up");

    uint8_t macos = MACOS, on = 1, off = 0;
    /* Board A: 1920x1080, board B: 1920x1440. */
    page_write(16, &macos, sizeof macos);
    page_write(165, &(uint16_t){1920}, sizeof(uint16_t));
    page_write(166, &(uint16_t){1080}, sizeof(uint16_t));
    page_write(46, &macos, sizeof macos);
    page_write(168, &(uint16_t){1920}, sizeof(uint16_t));
    page_write(169, &(uint16_t){1440}, sizeof(uint16_t));
    page_write(206, &on, sizeof on);
    check(state->config.seam_pixel_aligned == 1, "the switch is written through the config page path");

    save_config(state);
    sim_boot();
    check(state->config.seam_pixel_aligned == 1, "and it is still on after a reboot");

    int pointer_y = 0;
    uint8_t landed = 0;
    cross_to_the_other_computer(&pointer_y, &landed);
    check(landed == 1, "the pointer crosses to the other computer");
    check(pointer_y == 6144, "with the switch on: 270 pixels down 1080 is 270 down 1440");

    /* And off: the same fraction of the screen it always carried. */
    config_enable_hotkey_handler(state, &chord);
    sim_boot();
    page_write(206, &off, sizeof off);
    save_config(state);
    sim_boot();
    cross_to_the_other_computer(&pointer_y, &landed);
    check(landed == 1, "the pointer crosses to the other computer again");
    check(pointer_y == 8192, "with the switch off: the same fraction of the screen, as before");
}

/* ================================================== *
 * 5b. The slip-mode byte: a field that took a reserved byte
 * ================================================== *
 *
 * The board has to keep the three settings the page offers for a slip between
 * its own screens (0 mirror, 1 the row the OS kept, 2 the whole edge scaled)
 * across a reboot, and answer the page with it. And a board that was never told
 * anything about it — every configuration written before it existed — must read
 * zero, the mirror.
 */
static void test_the_slip_mode_is_stored(void) {
    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);
    sim_boot();

    check(state->config.seam_slip_mode == 0, "a fresh board mirrors, as every stored config says");

    hid_keyboard_report_t chord = {0};
    config_enable_hotkey_handler(state, &chord);
    sim_boot();

    uint8_t mode = 2;
    page_write(DH_SLIP_MODE_FIELD, &mode, sizeof mode);
    check(state->config.seam_slip_mode == 2, "the page writes the slip mode through the field id");

    /* Read while the board is still in config mode: that is the only time the
       page can talk to it. */
    uint8_t read_back = 0xff;
    check(page_read(DH_SLIP_MODE_FIELD, &read_back, sizeof read_back) && read_back == 2,
          "the page reads the same number back out of the board");

    save_config(state);
    sim_boot();
    check(state->config.seam_slip_mode == 2, "and it is still the whole edge scaled after a reboot");

    /* The other two, and the byte that means the mirror again. */
    mode = 1;
    page_write(DH_SLIP_MODE_FIELD, &mode, sizeof mode);
    save_config(state);
    sim_boot();
    check(state->config.seam_slip_mode == 1, "the row the OS kept survives a reboot too");
    mode = 0;
    page_write(DH_SLIP_MODE_FIELD, &mode, sizeof mode);
    save_config(state);
    sim_boot();
    check(state->config.seam_slip_mode == 0, "and zero is the mirror again");

    /* A configuration written before this byte existed holds zero, so a board
       that was set up by an older firmware keeps doing what it always did. */
    check(offsetof(config_t, seam_slip_mode) == offsetof(config_t, checksum) - 1,
          "the slip mode is the byte right before the checksum, where the padding was");
}

/* ================================================== *
 * 6. Two seams: side by side *and* stacked
 * ================================================== *
 *
 *   A副屏 | A主屏 | B副屏
 *           A主屏
 *           B主屏
 *
 * A meets B on its right (into B's screen 1) and below it (into B's screen
 * 2); B meets A on its left (screen 1) and above it (screen 2). Sliding the
 * cursor down off A's *second* screen must not cross anything: that edge has
 * no seam, which is what naming the screen on each seam is for.
 */

static uint8_t push_state(int output, int screen, int x, int y) {
    state->active_output = (uint8_t)output;
    state->config.output[output].screen_index = (uint8_t)screen;
    state->relative_mouse = false;
    state->pointer_x = (int16_t)x;
    state->pointer_y = (int16_t)y;
    state->tud_connected = true;
    sim_usb_set_mounted(true);
    sim_usb_set_ready(true);
    return 0;
}

/* Slide in one direction until the firmware asks to switch, and take it. */
static enum screen_pos_e slide(int move_x, int move_y) {
    for (int i = 0; i < 50; i++) {
        mouse_values_t values = {.move_x = move_x, .move_y = move_y};
        const enum screen_pos_e direction = update_mouse_position(state, &values);
        if (direction != NONE) {
            do_screen_switch(state, direction);
            return direction;
        }
    }
    return NONE;
}

static void test_two_seams_cross_by_direction_and_screen(void) {
    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);
    sim_boot();

    hid_keyboard_report_t chord = {0};
    config_enable_hotkey_handler(state, &chord);
    sim_boot();
    check(state->config_mode_active, "config mode, to lay out the two seams");

    uint8_t macos = MACOS;
    uint8_t right = 2, bottom = 5, left = 1, top = 4;
    uint8_t one = 1, two = 2;
    /* A: screen 1 is the main screen, screen 2 is the one to its left. */
    page_write(11, &two, sizeof two);   /* screen count */
    page_write(16, &macos, sizeof macos);
    page_write(98, &left, sizeof left); /* chain: index increases to the left */
    page_write(17, &right, sizeof right);
    page_write(207, &one, sizeof one);   /* right seam is on screen 1 */
    page_write(208, &one, sizeof one);   /* and lands on the other computer's screen 1 */
    page_write(209, &bottom, sizeof bottom);
    page_write(210, &one, sizeof one);   /* bottom seam is on screen 1 too */
    page_write(211, &two, sizeof two);   /* and lands on its screen 2 */
    page_write(165, &(uint16_t){1920}, sizeof(uint16_t));
    page_write(166, &(uint16_t){1080}, sizeof(uint16_t));
    /* B: screen 1 on top, screen 2 below it. */
    page_write(41, &two, sizeof two);
    page_write(46, &macos, sizeof macos);
    page_write(99, &bottom, sizeof bottom); /* chain: index increases downwards */
    page_write(47, &left, sizeof left);
    page_write(212, &one, sizeof one);
    page_write(213, &one, sizeof one);
    page_write(214, &top, sizeof top);
    page_write(215, &two, sizeof two);
    page_write(216, &one, sizeof one);
    page_write(168, &(uint16_t){1920}, sizeof(uint16_t));
    page_write(169, &(uint16_t){1440}, sizeof(uint16_t));
    page_write(182, &(uint16_t){2560}, sizeof(uint16_t));
    page_write(183, &(uint16_t){1440}, sizeof(uint16_t));

    save_config(state);
    sim_boot();
    check(state->config.output[0].border_direction_2 == 5 &&
              state->config.output[1].border_direction_2 == 4,
          "both seams are still there after a reboot");

    /* Right off the main screen: onto the other computer's screen 1. */
    push_state(0, 1, 32700, 20000);
    check(slide(200, 0) == RIGHT, "sliding right off the main screen crosses");
    check(state->active_output == 1, "and the cursor is on the other computer");
    check(state->config.output[1].screen_index == 1,
          "the right seam lands on the screen it named");

    /* Down off the same screen: onto its screen 2. */
    push_state(0, 1, 20000, 32700);
    check(slide(0, 200) == BOTTOM, "sliding down off the main screen crosses");
    check(state->active_output == 1, "and the cursor is on the other computer");
    check(state->config.output[1].screen_index == 2,
          "the bottom seam lands on the screen it named");

    /* Down off the *second* screen: nothing below it, so no crossing. */
    push_state(0, 2, 20000, 32700);
    check(slide(0, 200) == NONE, "there is no seam below the second screen");
    check(state->active_output == 0, "so the cursor stays on this computer");

    /* Back the other way: left off B's screen 1, up off B's screen 2. */
    push_state(1, 1, 60, 20000);
    check(slide(-200, 0) == LEFT, "sliding left off its screen 1 crosses back");
    check(state->active_output == 0 && state->config.output[0].screen_index == 1,
          "and lands on our screen 1");

    push_state(1, 2, 20000, 60);
    check(slide(0, -200) == TOP, "sliding up off its screen 2 crosses back");
    check(state->active_output == 0 && state->config.output[0].screen_index == 1,
          "and lands on our screen 1 again");

    /* The sideways chain still works: left off screen 1 is the second screen,
       not a crossing. */
    push_state(0, 1, 60, 20000);
    (void)slide(-200, 0);
    check(state->active_output == 0, "there is no seam to the left of the main screen");
    check(state->config.output[0].screen_index == 2,
          "so that edge is the chain's, and the cursor walks onto the second screen");
}

/* ================================================== *
 * 6b. The T on the desk: A's screen 1 has two seams, B's screens one each
 * ================================================== *
 *
 *        A副屏 | A主屏 | B副屏
 *                A主屏
 *                B主屏
 *
 * A: chain Left, first seam Right on screen 1 (landing on B's screen 2),
 *    second seam Bottom on screen 1 (landing on B's screen 1).
 * B: chain Right, first seam Left on screen 2 (landing on A's screen 1),
 *    second seam Top on screen 1 (landing on A's screen 1).
 *
 * Both outputs also carry the four seam segments the drag layout writes, so
 * the crossing goes through dh_seam_map (MAPPED) and not the legacy fallback.
 */
static void test_t_layout_crosses_each_screen_its_own_way(void) {
    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);
    sim_boot();

    hid_keyboard_report_t chord = {0};
    config_enable_hotkey_handler(state, &chord);
    sim_boot();

    const uint8_t left = 1, right = 2, top = 4, bottom = 5;
    const uint8_t one = 1, two = 2, macos = MACOS;

    /* Output A: main screen 1, its second screen to the left. */
    page_write(11, &two, sizeof two);
    page_write(16, &macos, sizeof macos);
    page_write(98, &left, sizeof left);
    page_write(17, &right, sizeof right);
    page_write(207, &one, sizeof one);
    page_write(208, &two, sizeof two);
    page_write(209, &bottom, sizeof bottom);
    page_write(210, &one, sizeof one);
    page_write(211, &one, sizeof one);
    page_write_u16(165, 2560); page_write_u16(166, 1440);
    page_write_u16(170, 2560); page_write_u16(171, 1600);
    page_write(140, &one, sizeof one); page_write_u16(141, 0); page_write_u16(142, 65535);
    page_write(217, &right, sizeof right);
    page_write(143, &one, sizeof one); page_write_u16(144, 0); page_write_u16(145, 65535);
    page_write(218, &bottom, sizeof bottom);

    /* Output B: main screen 1 below A's main, screen 2 to its right. */
    page_write(41, &two, sizeof two);
    page_write(46, &macos, sizeof macos);
    page_write(99, &right, sizeof right);
    page_write(47, &left, sizeof left);
    page_write(212, &two, sizeof two);
    page_write(213, &one, sizeof one);
    page_write(214, &top, sizeof top);
    page_write(215, &one, sizeof one);
    page_write(216, &one, sizeof one);
    page_write_u16(168, 2560); page_write_u16(169, 1440);
    page_write_u16(182, 2560); page_write_u16(183, 1600);
    page_write_i16(200, -1600); /* B 副屏挂在 B 主屏上方一整屏 */
    page_write(152, &two, sizeof two); page_write_u16(153, 0); page_write_u16(154, 65535);
    page_write(221, &left, sizeof left);
    page_write(155, &one, sizeof one); page_write_u16(156, 0); page_write_u16(157, 65535);
    page_write(222, &top, sizeof top);

    save_config(state);
    sim_boot();

    check(state->config.output[0].border_screen == 1 && state->config.output[0].border_screen_2 == 1 &&
              state->config.output[1].border_screen == 2 &&
              state->config.output[1].border_screen_2 == 1,
          "each seam sits on the screen its output named");
    check(state->config.output[1].seam_ranges[0].direction == DH_DIRECTION_LEFT &&
              state->config.output[1].seam_ranges[0].screen_index == 2,
          "B's first segment answers to the left from its screen 2");

    /* A's screen 1, right: B's screen 2. */
    push_state(0, 1, 32700, 20000);
    check(slide(200, 0) == RIGHT, "sliding right off A's screen 1 crosses");
    check(state->active_output == 1 && state->config.output[1].screen_index == 2,
          "and lands on B's screen 2, the one the seam named");

    /* B's screen 2, left: back to A's screen 1. */
    push_state(1, 2, 60, 20000);
    check(slide(-200, 0) == LEFT, "sliding left off B's screen 2 crosses back");
    check(state->active_output == 0 && state->config.output[0].screen_index == 1,
          "and lands on A's screen 1, not on B's other screen");

    /* A's screen 1, down: B's screen 1. */
    push_state(0, 1, 20000, 32700);
    check(slide(0, 200) == BOTTOM, "sliding down off A's screen 1 crosses");
    check(state->active_output == 1 && state->config.output[1].screen_index == 1,
          "and lands on B's screen 1");

    /* B's screen 1, up: back to A's screen 1. */
    push_state(1, 1, 20000, 60);
    check(slide(0, -200) == TOP, "sliding up off B's screen 1 crosses back");
    check(state->active_output == 0 && state->config.output[0].screen_index == 1,
          "and lands on A's screen 1");

    /* The edges with no seam stay put. */
    push_state(1, 2, 20000, 60);
    check(slide(0, -200) == NONE && state->active_output == 1,
          "there is no seam above B's screen 2");
    push_state(1, 1, 60, 20000);
    check(slide(-200, 0) == NONE && state->active_output == 1,
          "there is no seam to the left of B's screen 1");
    push_state(0, 2, 20000, 32700);
    check(slide(0, 200) == NONE && state->active_output == 0,
          "there is no seam below A's screen 2");
    push_state(0, 2, 32700, 20000);
    (void)slide(200, 0);
    check(state->active_output == 0 && state->config.output[0].screen_index == 1,
          "right off A's screen 2 is the chain's, walking onto screen 1");
}

/* ================================================== *
 * 7. After an upgrade, the helper changes the configuration
 * ================================================== */

static void test_helper_config_after_an_upgrade(void) {
    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);
    config_v15_t old;
    old_configuration(&old);

    /* The first boot on the new firmware: the old configuration is carried
       over in memory, and the flash still holds the old bytes until a Save. */
    sim_boot();
    check(state->config.version == CURRENT_CONFIG_VERSION,
          "the board a helper finds is the one that has just carried a configuration over");

    /* Now the whole way in: the helper's ConfigService asking this board's own
       handler, one frame per field. */
    failures += helper_config_sim_checks();
}

/* ================================================== *
 * 8. The trace ring keeps the cursor decisions, not the helper's heartbeat
 * ================================================== *
 *
 * The helper repeats "my computer is awake" on every frame it sends. Recorded
 * each time, 200 of them fill the 64-record ring and push the cursor decision
 * out of it — which is what a real board was doing, so the trace a user read
 * back held nothing but sleep-sync records.
 */
static void test_trace_ring_survives_helper_heartbeats(void) {
    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);
    sim_boot();

    cursor_trace_event(state, DH_CURSOR_TRACE_DECISION, 0, 0, 9, 0, 1);
    for (int i = 0; i < 200; i++)
        channel_lifecycle_host_sleep(state, false);

    bool kept = false;
    for (size_t i = 0; i < cursor_trace_count(); i++) {
        dh_cursor_trace_record_t record;
        if (cursor_trace_read(i, &record) && record.event == DH_CURSOR_TRACE_DECISION)
            kept = true;
    }
    check(kept, "a burst of helper sleep reports leaves the cursor decision in the ring");

    /* A state that really changed is still recorded. */
    channel_lifecycle_host_sleep(state, true);
    bool noted = false;
    for (size_t i = 0; i < cursor_trace_count(); i++) {
        dh_cursor_trace_record_t record;
        if (cursor_trace_read(i, &record) && record.event == DH_CURSOR_TRACE_SLEEP_SYNC &&
            record.query_id == DH_SLEEP_SYNC_TRACE_HELPER_SAYS && record.move_x == 1)
            noted = true;
    }
    check(noted, "the helper actually saying it sleeps is still recorded");
}

int main(void) {
    sim_flash_init();

    test_settings_round_trip();
    test_old_configuration_is_carried_over();
    test_a_sector_that_matches_nothing_still_boots();
    test_mouse_report_reaches_the_host();
    test_crossing_uses_the_stored_screens();
    test_seam_pixel_alignment();
    test_the_slip_mode_is_stored();
    test_two_seams_cross_by_direction_and_screen();
    test_t_layout_crosses_each_screen_its_own_way();
    test_every_earlier_configuration_is_carried_over();
    test_helper_config_after_an_upgrade();
    test_trace_ring_survives_helper_heartbeats();

    if (failures) {
        fprintf(stderr, "sim: %d check(s) failed\n", failures);
        return 1;
    }
    printf("sim: %d checks passed\n", checks + sim_helper_check_count());
    printf("sim: the firmware booted, kept its settings, carried the version 15, 16 and 17 "
           "configurations over, sent a mouse report, crossed screens at the height the page "
           "stored, crossed to the other computer in pixels, "
           "crossed a second seam by direction and screen, kept the slip mode the page wrote, "
           "and was changed over the helper's config frames — including "
           "the answers it gives a request it will not carry out\n");
    return 0;
}
