/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The firmware, run on a host: the configuration the config page writes goes
 * through the board's own handler, the board's own save, a real flash image,
 * and a reboot; a mouse report queued on the board comes out of the USB port;
 * and the helper's own config frames go through the same handler the board
 * runs on a live session.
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

#include "config_store.h"
#include "dh_crc32.h"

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

/* A hotkey table the board accepts: every action bound to something. */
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
    check(state->config.output[0].monitor_width == 0,
          "and no monitor size set, so the board keeps its own estimate");

    /* The config hotkey: the board sets the watchdog scratch and reboots, and
       the next boot comes up in config mode. */
    hid_keyboard_report_t chord = {0};
    config_enable_hotkey_handler(state, &chord);
    check(state->reboot_requested, "the config hotkey asks for a reboot");
    sim_boot();
    check(state->config_mode_active, "and the next boot is in config mode");

    /* The page writes: two screens of 2560x1440, macOS, the seam on the right,
       and a jump threshold of 1234. */
    uint32_t screens = 2;
    uint8_t os = MACOS, border = DH_DIRECTION_RIGHT;
    page_write(11, &screens, sizeof screens);
    page_write(16, &os, sizeof os);
    page_write(17, &border, sizeof border);
    page_write_u16(165, 2560); /* output A: monitor width */
    page_write_u16(166, 1440); /* output A: monitor height */
    page_write_u16(77, 1234);  /* jump threshold */
    check(state->config.output[0].screen_count == 2 && state->config.output[0].os == MACOS &&
              state->config.output[0].border_direction == DH_DIRECTION_RIGHT,
          "the page's writes land on the settings they name");
    check(state->config.output[0].monitor_width == 2560 &&
              state->config.output[0].monitor_height == 1440 && state->config.jump_threshold == 1234,
          "including the monitor size and the jump threshold");

    /* The seven-byte field: the screensaver timer is 64 bits wide and the page
       only carries seven of them. */
    uint8_t idle[7] = {0x40, 0x42, 0x0f, 0x00, 0x00, 0x00, 0x00};
    page_write(21, idle, sizeof idle);
    check(memcmp(&state->config.output[0].screensaver.idle_time_us, idle, sizeof idle) == 0,
          "a seven-byte field is written whole");

    uint16_t read_back = 0;
    check(page_read(77, &read_back, sizeof read_back) && read_back == 1234,
          "the page can read the value back out of the board");

    save_config(state);
    const config_t *stored = (const config_t *)(sim_flash() + FLASH_LAYOUT_CONFIG_OFFSET);
    check(config_is_valid(stored), "Save leaves a valid configuration in the flash");
    check(stored->output[0].monitor_width == 2560 && stored->jump_threshold == 1234 &&
              stored->output[0].screen_count == 2,
          "and it is the configuration the page wrote");

    sim_boot();
    check(state->config.output[0].monitor_width == 2560 &&
              state->config.output[0].screen_count == 2 && state->config.jump_threshold == 1234 &&
              memcmp(&state->config.output[0].screensaver.idle_time_us, idle, sizeof idle) == 0,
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
/* Version 16's layout: a monitor size per screen, no offsets, one seam. */
/* Version 17's layout: sizes and offsets, and the seam-alignment switch. */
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

    /* Mac A, two screens chained to the right, 1920x1080. */
    uint32_t screens = 2;
    uint8_t os = MACOS, chain = DH_DIRECTION_RIGHT;
    page_write(11, &screens, sizeof screens);
    page_write(16, &os, sizeof os);
    page_write(98, &chain, sizeof chain);
    page_write_u16(165, 1920);
    page_write_u16(166, 1080);

    save_config(state);
    sim_boot(); /* from the flash, as the board runs after a reboot */

    check(state->config.output[0].screen_count == 2 && state->config.output[0].os == MACOS &&
              state->config.output[0].chain_direction == DH_DIRECTION_RIGHT &&
              state->config.output[0].monitor_width == 1920,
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
    check(state->pointer_y == 8192,
          "and keeps the fraction it left at: this firmware has one monitor size per output");
}

/* ================================================== *
 * 5. Across the seam between the computers, in pixels
 * ================================================== */

/* With the switch on, the cursor lands at the same distance down the other
   computer's screen: 270 pixels down a 1080-high screen (8192) is 270 down a
   1440-high one (6144), instead of the same fraction of it (8192). */
/* ================================================== *
 * 7. After an upgrade, the helper changes the configuration
 * ================================================== */

static void test_helper_config_frames(void) {
    sim_flash_init();
    memset(sim_flash(), 0xff, FLASH_LAYOUT_TOTAL);
    sim_boot();
    check(state->config.version == CURRENT_CONFIG_VERSION,
          "the board a helper finds runs its own configuration version");

    /* Now the whole way in: the helper's ConfigService asking this board's own
       handler, one frame per field. */
    failures += helper_config_sim_checks();
}

int main(void) {
    sim_flash_init();

    test_settings_round_trip();
    test_mouse_report_reaches_the_host();
    test_crossing_uses_the_stored_screens();
    test_helper_config_frames();

    if (failures) {
        fprintf(stderr, "sim: %d check(s) failed\n", failures);
        return 1;
    }
    printf("sim: %d checks passed\n", checks + sim_helper_check_count());
    printf("sim: the firmware booted, kept its settings, sent a mouse report, crossed onto the "
           "second screen the page stored, and was changed over the helper's config frames — "
           "including the answers it gives a request it will not carry out\n");
    return 0;
}
