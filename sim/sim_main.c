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

#include "config_legacy.h"
#include "config_store.h"
#include "dh_crc32.h"

static device_t *state = &global_state;
static int failures;

static void check(bool ok, const char *what) {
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
static void boot(void) {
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
    boot();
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
    boot();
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

    boot();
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

static void test_old_configuration_is_carried_over(void) {
    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);

    config_v15_t old;
    memset(&old, 0, sizeof old);
    old.magic_header = CONFIG_MAGIC_HEADER;
    old.version = CONFIG_VERSION_V15;
    old.jump_threshold = 1234;
    old.channel_paired = 1;
    old.clip_cap_mb = 25;
    old.led_off_sec = 900;
    old.output[0].monitor_width = 2560;
    old.output[0].monitor_height = 1440;
    old.output[0].screen_count = 4;
    valid_hotkeys(old.hotkeys);
    for (size_t i = 0; i < sizeof old.channel_shared_secret; i++)
        old.channel_shared_secret[i] = (uint8_t)(0x5a + i);
    for (size_t i = 0; i < sizeof old.channel_helper_key_id; i++)
        old.channel_helper_key_id[i] = (uint8_t)(0x21 + i);
    seal_v15(&old);

    /* The bytes an older firmware would have left behind, in the same sector. */
    sim_flash_put(FLASH_LAYOUT_CONFIG_OFFSET, &old, sizeof old);
    check(!config_is_valid((const config_t *)(sim_flash() + FLASH_LAYOUT_CONFIG_OFFSET)),
          "an old configuration is not one this firmware can read as its own");

    boot();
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

    boot();
    check(state->config.jump_threshold == 1234 && state->config.channel_paired == 1,
          "and the boot after that reads it directly");
}

/* ================================================== *
 * 3. A mouse report the board queues comes out of the USB port
 * ================================================== */

static void test_mouse_report_reaches_the_host(void) {
    boot();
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
    boot();

    hid_keyboard_report_t chord = {0};
    config_enable_hotkey_handler(state, &chord);
    check(state->reboot_requested, "the config hotkey asks for a reboot");
    boot();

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
    boot(); /* from the flash, as the board runs after a reboot */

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
    boot();

    hid_keyboard_report_t chord = {0};
    config_enable_hotkey_handler(state, &chord);
    boot();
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
    boot();
    check(state->config.seam_pixel_aligned == 1, "and it is still on after a reboot");

    int pointer_y = 0;
    uint8_t landed = 0;
    cross_to_the_other_computer(&pointer_y, &landed);
    check(landed == 1, "the pointer crosses to the other computer");
    check(pointer_y == 6144, "with the switch on: 270 pixels down 1080 is 270 down 1440");

    /* And off: the same fraction of the screen it always carried. */
    config_enable_hotkey_handler(state, &chord);
    boot();
    page_write(206, &off, sizeof off);
    save_config(state);
    boot();
    cross_to_the_other_computer(&pointer_y, &landed);
    check(landed == 1, "the pointer crosses to the other computer again");
    check(pointer_y == 8192, "with the switch off: the same fraction of the screen, as before");
}

int main(void) {
    sim_flash_init();

    test_settings_round_trip();
    test_old_configuration_is_carried_over();
    test_mouse_report_reaches_the_host();
    test_crossing_uses_the_stored_screens();
    test_seam_pixel_alignment();

    if (failures) {
        fprintf(stderr, "sim: %d check(s) failed\n", failures);
        return 1;
    }
    printf("sim: the firmware booted, kept its settings, carried an old configuration over, "
           "sent a mouse report, crossed screens at the height the page stored, and crossed "
           "to the other computer in pixels\n");
    return 0;
}
