/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * An upgrade keeps the settings (#313).
 *
 * A stored configuration from an earlier firmware is read through the frozen
 * layout it was written with and carried over to this one: every setting, the
 * pairing key and the pairing secret, and the one monitor size earlier
 * versions had lands on the main screen. It is the gate that the migration is
 * telling the truth about old bytes — a checksum over the wrong layout is
 * exactly the failure that would read settings from the wrong offsets.
 */

#include <stdio.h>
#include <string.h>

#include "config_legacy.h"
#include "config_store.h"
#include "dh_crc32.h"
#include "dh_screen_geometry.h"

static int failures;

/* Stands in for the firmware's default_config: what a board with no usable
   stored configuration starts from. */
static config_t default_config;

static void check(bool ok, const char *what) {
    if (!ok) {
        failures++;
        fprintf(stderr, "FAIL: %s\n", what);
    }
}

/* A stored configuration as an earlier firmware sealed it: its own layout, its
   own length, its own checksum. */
static void seal_legacy(void *cfg, size_t checked, size_t checksum_offset) {
    const uint32_t checksum = dh_crc32((const uint8_t *)cfg, checked);
    memcpy((uint8_t *)cfg + checksum_offset, &checksum, sizeof checksum);
}

static void fill_bytes(void *to, size_t length, uint8_t seed) {
    uint8_t *bytes = to;
    for (size_t i = 0; i < length; i++)
        bytes[i] = (uint8_t)(seed + i);
}


/* A hotkey table the board may run with: one binding per action, no repeats. */
static void set_valid_hotkeys(dh_hotkey_t *hotkeys) {
    memset(hotkeys, 0, sizeof(dh_hotkey_t) * DH_HOTKEY_ACTION_COUNT);
    for (unsigned int i = 0; i < DH_HOTKEY_ACTION_COUNT; i++) {
        hotkeys[i].modifier = 0x02;
        hotkeys[i].key_count = 1;
        hotkeys[i].keys[0] = (uint8_t)(0x04 + i);
        hotkeys[i].action_id = (uint8_t)i;
    }
}

static void test_v15_keeps_settings(void) {
    config_v15_t old;
    memset(&old, 0, sizeof old);
    old.magic_header = CONFIG_MAGIC_HEADER;
    old.version = CONFIG_VERSION_V15;
    old.force_mouse_boot_mode = 7;
    old.force_kbd_boot_protocol = 9;
    old.kbd_led_as_indicator = 11;
    old.enable_acceleration = 1;
    old.enforce_ports = 2;
    old.jump_threshold = 1234;
    old.channel_paired = 1;
    fill_bytes(old.channel_helper_key_id, sizeof old.channel_helper_key_id, 0x21);
    fill_bytes(old.channel_shared_secret, sizeof old.channel_shared_secret, 0x5a);
    old.clip_block_a_to_b = 3;
    old.clip_block_b_to_a = 4;
    old.clip_cap_mb = 25;
    old.led_off_mode = 5;
    old.led_off_sec = 900;
    old.sleep_sync = 6;
    old.sleep_idle_min = 42;
    fill_bytes(old.hotkeys, sizeof old.hotkeys, 0x11);
    old.output[0].number = 0;
    old.output[0].screen_count = 3;
    old.output[0].screen_index = 2;
    old.output[0].speed_x = 13;
    old.output[0].speed_y = 17;
    old.output[0].border.start = 100;
    old.output[0].border.end = 200;
    old.output[0].os = WINDOWS;
    old.output[0].chain_direction = 2;
    old.output[0].border_direction = 1;
    old.output[0].mouse_park_pos = 4;
    old.output[0].swap_ctrl_gui = 1;
    old.output[0].pointer_speed = 12;
    old.output[0].monitor_width = 2560;
    old.output[0].monitor_height = 1440;
    old.output[0].seam_ranges[2].screen_index = 3;
    old.output[0].seam_ranges[2].start = 1000;
    old.output[0].seam_ranges[2].end = 2000;
    fill_bytes(&old.output[0].keymap, sizeof old.output[0].keymap, 0x77);
    old.output[0].screensaver.mode = 1;
    old.output[0].screensaver.idle_time_us = 123456789012ull;
    old.output[1].os = MACOS;
    old.output[1].screen_count = 2;
    old.output[1].monitor_width = 1920;
    old.output[1].monitor_height = 1080;
    old.output[1].speed_x = 21;
    seal_legacy(&old, offsetof(config_v15_t, checksum), offsetof(config_v15_t, checksum));

    config_t migrated;
    check(config_migrate_from(&old, sizeof old, &migrated), "a version 15 config migrated");
    check(config_is_valid(&migrated), "the migrated config is one this firmware may use");
    check(migrated.version == CURRENT_CONFIG_VERSION, "the migrated config carries this version");

    check(migrated.force_mouse_boot_mode == 7 && migrated.force_kbd_boot_protocol == 9 &&
              migrated.kbd_led_as_indicator == 11,
          "the boot and LED settings carried over");
    check(migrated.enable_acceleration == 1 && migrated.enforce_ports == 2 &&
              migrated.jump_threshold == 1234,
          "the pointer settings carried over");
    check(memcmp(migrated.hotkeys, old.hotkeys, sizeof old.hotkeys) == 0,
          "every hotkey carried over");
    check(migrated.channel_paired == 1 &&
              memcmp(migrated.channel_helper_key_id, old.channel_helper_key_id,
                     sizeof old.channel_helper_key_id) == 0,
          "the paired helper key id carried over");
    check(memcmp(migrated.channel_shared_secret, old.channel_shared_secret,
                 sizeof old.channel_shared_secret) == 0,
          "the pairing secret carried over: no need to pair again");
    check(migrated.clip_block_a_to_b == 3 && migrated.clip_block_b_to_a == 4 &&
              migrated.clip_cap_mb == 25,
          "the clipboard settings carried over");
    check(migrated.led_off_mode == 5 && migrated.led_off_sec == 900 &&
              migrated.sleep_sync == 6 && migrated.sleep_idle_min == 42,
          "the LED and sleep settings carried over");

    check(migrated.output[0].screen_count == 3 && migrated.output[0].screen_index == 2 &&
              migrated.output[0].os == WINDOWS && migrated.output[0].pointer_speed == 12 &&
              migrated.output[0].chain_direction == 2 &&
              migrated.output[0].border_direction == 1 &&
              migrated.output[0].mouse_park_pos == 4 && migrated.output[0].swap_ctrl_gui == 1,
          "output A's settings carried over");
    check(migrated.output[0].speed_x == 13 && migrated.output[0].speed_y == 17 &&
              migrated.output[0].border.start == 100 && migrated.output[0].border.end == 200,
          "output A's speeds and border carried over");
    /* The ranges carried over, and each configured one was handed the single
       direction there was (v1.4, config version 18). */
    check(migrated.output[0].seam_ranges[2].screen_index == 3 &&
              migrated.output[0].seam_ranges[2].start == 1000 &&
              migrated.output[0].seam_ranges[2].end == 2000 &&
              migrated.output[0].seam_ranges[2].direction == old.output[0].border_direction,
          "output A's seam ranges carried over, answering to its border direction");
    check(migrated.output[0].seam_ranges[0].screen_index == 0 &&
              migrated.output[0].seam_ranges[0].direction == 0,
          "an unconfigured seam range stays unconfigured");
    check(memcmp(&migrated.output[0].keymap, &old.output[0].keymap,
                 sizeof old.output[0].keymap) == 0,
          "output A's keymap carried over");
    check(migrated.output[0].screensaver.mode == 1 &&
              migrated.output[0].screensaver.idle_time_us == 123456789012ull,
          "output A's screensaver carried over");
    check(migrated.output[1].os == MACOS && migrated.output[1].screen_count == 2 &&
              migrated.output[1].speed_x == 21,
          "output B's settings carried over");

    /* The one size per output is the main screen's now; every other screen
       follows it, and no screen has an offset of its own. */
    check(migrated.output[0].monitor_size[0].width == 2560 &&
              migrated.output[0].monitor_size[0].height == 1440,
          "output A's monitor size became the main screen's");
    check(migrated.output[1].monitor_size[0].width == 1920 &&
              migrated.output[1].monitor_size[0].height == 1080,
          "output B's monitor size became the main screen's");
    for (unsigned int i = 1; i < DH_MONITOR_SIZE_CAPACITY; i++)
        check(migrated.output[0].monitor_size[i].width == 0 &&
                  migrated.output[0].monitor_size[i].height == 0,
              "the other screens follow the main screen until they are filled in");
    for (unsigned int i = 0; i < DH_MONITOR_SIZE_CAPACITY; i++)
        check(migrated.output[0].monitor_offset[i] == 0, "screens start level with the main one");
}

static void test_v16_keeps_per_screen_sizes(void) {
    config_v16_t old;
    memset(&old, 0, sizeof old);
    old.magic_header = CONFIG_MAGIC_HEADER;
    old.version = CONFIG_VERSION_V16;
    old.jump_threshold = 777;
    old.channel_paired = 1;
    fill_bytes(old.channel_shared_secret, sizeof old.channel_shared_secret, 0x3c);
    old.output[0].screen_count = 4;
    old.output[0].os = WINDOWS;
    old.output[0].pointer_speed = 18;
    old.output[0].monitor_size[0] = (dh_monitor_size_t){3840, 2160};
    old.output[0].monitor_size[1] = (dh_monitor_size_t){2560, 1440};
    old.output[0].monitor_size[3] = (dh_monitor_size_t){1920, 1080};
    old.output[0].seam_ranges[1].screen_index = 2;
    old.output[0].seam_ranges[1].start = 33;
    old.output[0].seam_ranges[1].end = 65534;
    old.output[1].monitor_size[0] = (dh_monitor_size_t){1920, 1200};
    seal_legacy(&old, offsetof(config_v16_t, checksum), offsetof(config_v16_t, checksum));

    config_t migrated;
    check(config_migrate_from(&old, sizeof old, &migrated), "a version 16 config migrated");
    check(config_is_valid(&migrated), "the migrated version 16 config validates");
    check(migrated.jump_threshold == 777 && migrated.channel_paired == 1 &&
              memcmp(migrated.channel_shared_secret, old.channel_shared_secret,
                     sizeof old.channel_shared_secret) == 0,
          "the version 16 config's settings and pairing carried over");
    check(migrated.output[0].monitor_size[0].width == 3840 &&
              migrated.output[0].monitor_size[0].height == 2160 &&
              migrated.output[0].monitor_size[1].width == 2560 &&
              migrated.output[0].monitor_size[3].width == 1920 &&
              migrated.output[0].monitor_size[3].height == 1080,
          "every per-screen size carried over");
    check(migrated.output[0].monitor_size[2].width == 0 &&
              migrated.output[0].monitor_size[6].width == 0,
          "the screens that had no size of their own still have none");
    check(migrated.output[1].monitor_size[0].width == 1920 &&
              migrated.output[1].monitor_size[0].height == 1200,
          "output B's per-screen sizes carried over");
    check(migrated.output[0].seam_ranges[1].direction == old.output[0].border_direction,
          "the version 16 seam range answers to its border direction");
    check(migrated.output[0].seam_ranges[1].screen_index == 2 &&
              migrated.output[0].seam_ranges[1].start == 33 &&
              migrated.output[0].seam_ranges[1].end == 65534,
          "the version 16 seam ranges carried over");
    for (unsigned int i = 0; i < DH_MONITOR_SIZE_CAPACITY; i++)
        check(migrated.output[0].monitor_offset[i] == 0,
              "screens the version 16 config never placed start level");
}

static void test_refuses_what_it_cannot_read(void) {
    config_v15_t old;
    memset(&old, 0, sizeof old);
    old.magic_header = CONFIG_MAGIC_HEADER;
    old.version = CONFIG_VERSION_V15;
    old.jump_threshold = 555;
    seal_legacy(&old, offsetof(config_v15_t, checksum), offsetof(config_v15_t, checksum));

    config_t out;
    /* A disturbed configuration: the checksum no longer covers what it holds. */
    config_v15_t disturbed = old;
    disturbed.jump_threshold = 556;
    check(!config_migrate_from(&disturbed, sizeof disturbed, &out),
          "a disturbed version 15 config is not migrated");

    /* The checksum of the new layout, over the old bytes: not the same bytes
       and not the same length, so it cannot be accepted. */
    config_v15_t wrong_checksum = old;
    const uint32_t checksum =
        dh_crc32((const uint8_t *)&wrong_checksum, offsetof(config_v15_t, checksum));
    memcpy((uint8_t *)&wrong_checksum + offsetof(config_v15_t, checksum) - 4, &checksum, 4);
    check(!config_migrate_from(&wrong_checksum, sizeof wrong_checksum, &out),
          "a checksum written over other bytes is not migrated");

    /* An erased sector. */
    config_v15_t erased;
    memset(&erased, 0xff, sizeof erased);
    check(!config_migrate_from(&erased, sizeof erased, &out), "an erased sector is not migrated");

    /* A configuration from this firmware: load_config's own check handles it,
       and there is nothing to translate. */
    config_v15_t current = old;
    current.version = CURRENT_CONFIG_VERSION;
    seal_legacy(&current, offsetof(config_v15_t, checksum), offsetof(config_v15_t, checksum));
    check(!config_migrate_from(&current, sizeof current, &out),
          "a config from this firmware is not migrated");

    /* A version from firmware this board has never run. */
    config_v15_t future = old;
    future.version = CURRENT_CONFIG_VERSION + 1;
    seal_legacy(&future, offsetof(config_v15_t, checksum), offsetof(config_v15_t, checksum));
    check(!config_migrate_from(&future, sizeof future, &out),
          "a config from a newer firmware is not migrated");

    /* A buffer too short to hold the layout the version claims. */
    check(!config_migrate_from(&old, sizeof old - 1, &out),
          "a truncated version 15 config is not migrated");
    check(!config_migrate_from(&old, 4, &out), "four bytes are not a config");
    check(!config_migrate_from(NULL, sizeof old, &out), "no stored config is not a config");
}


/* The whole decision load_config makes, from the bytes in flash to what the
   board runs with (#313): its own configuration, an earlier one carried over,
   or the defaults. */
/*
 * v17 to v18: the second seam and the screens the seams belong to arrive, and
 * each seam range gains the direction it answers to. Everything already stored
 * has to survive that, and the six new bytes an output have to read as "there
 * is only one seam, on the screen the old rule picked".
 */
static void test_v17_keeps_its_settings_and_gains_no_second_seam(void) {
    config_v17_t old;
    memset(&old, 0, sizeof old);
    old.magic_header = CONFIG_MAGIC_HEADER;
    old.version = CONFIG_VERSION_V17;
    old.jump_threshold = 555;
    old.channel_paired = 1;
    fill_bytes(old.channel_shared_secret, sizeof old.channel_shared_secret, 0x5a);
    old.seam_pixel_aligned = 1;
    old.sleep_sync = 3;
    old.output[0].screen_count = 2;
    old.output[0].os = MACOS;
    old.output[0].chain_direction = 1;
    old.output[0].border_direction = 2;
    old.output[0].monitor_size[0] = (dh_monitor_size_t){1920, 1080};
    old.output[0].monitor_size[1] = (dh_monitor_size_t){1280, 1024};
    old.output[0].monitor_offset[1] = 200;
    old.output[0].seam_ranges[0].screen_index = 1;
    old.output[0].seam_ranges[0].start = 0;
    old.output[0].seam_ranges[0].end = 32767;
    old.output[1].os = MACOS;
    old.output[1].border_direction = 1;
    old.output[1].monitor_size[0] = (dh_monitor_size_t){1920, 1440};
    old.output[1].seam_ranges[0].screen_index = 1;
    old.output[1].seam_ranges[0].start = 100;
    old.output[1].seam_ranges[0].end = 60000;
    seal_legacy(&old, offsetof(config_v17_t, checksum), offsetof(config_v17_t, checksum));

    config_t migrated;
    check(config_migrate_from(&old, sizeof old, &migrated), "a version 17 config migrated");
    check(config_is_valid(&migrated), "the migrated version 17 config validates");
    check(migrated.version == CURRENT_CONFIG_VERSION, "it carries this version");

    check(migrated.jump_threshold == 555 && migrated.channel_paired == 1 &&
              memcmp(migrated.channel_shared_secret, old.channel_shared_secret,
                     sizeof old.channel_shared_secret) == 0,
          "the settings and pairing carried over");
    check(migrated.seam_pixel_aligned == 1 && migrated.sleep_sync == 3,
          "the seam switch and sleep sync carried over");
    /* The slip mode did not exist when these were written: the byte comes out
       zero, which is the mirror the board has always done. */
    check(migrated.seam_slip_mode == DH_SLIP_MODE_MIRROR,
          "the slip mode a version 17 config never held is the mirror");
    check(migrated.output[0].chain_direction == 1 && migrated.output[0].border_direction == 2 &&
              migrated.output[0].os == MACOS && migrated.output[0].screen_count == 2,
          "output A's layout carried over");
    check(migrated.output[0].monitor_size[1].width == 1280 &&
              migrated.output[0].monitor_size[1].height == 1024 &&
              migrated.output[0].monitor_offset[1] == 200,
          "the per-screen sizes and offsets carried over");
    check(migrated.output[1].monitor_size[0].width == 1920 &&
              migrated.output[1].monitor_size[0].height == 1440,
          "output B's per-screen size carried over");

    /* The range answers to the direction its output crossed in. */
    check(migrated.output[0].seam_ranges[0].direction == 2 &&
              migrated.output[1].seam_ranges[0].direction == 1,
          "each seam range was handed its output's border direction");
    check(migrated.output[0].seam_ranges[0].end == 32767 &&
              migrated.output[1].seam_ranges[0].start == 100,
          "the ranges themselves carried over");

    /* One seam, on the screen the old rule picked, landing where the other
       computer's cursor was: zero in every one of the six new bytes. */
    for (unsigned int i = 0; i < NUM_SCREENS; i++) {
        check(migrated.output[i].border_direction_2 == 0 &&
                  migrated.output[i].border_screen == 0 &&
                  migrated.output[i].border_target_screen == 0 &&
                  migrated.output[i].border_screen_2 == 0 &&
                  migrated.output[i].border_target_screen_2 == 0,
              "a version 17 config gained no second seam and named no screens");
    }
}

static void test_what_the_board_runs_with(void) {
    memset(&default_config, 0, sizeof default_config);

    /* A configuration this firmware wrote. */
    config_t stored;
    memset(&stored, 0, sizeof stored);
    stored.magic_header = CONFIG_MAGIC_HEADER;
    stored.version = CURRENT_CONFIG_VERSION;
    stored.jump_threshold = 4242;
    set_valid_hotkeys(stored.hotkeys);
    config_seal(&stored);

    config_t out;
    check(config_resolve(&stored, sizeof stored, &default_config, &out) == CONFIG_SOURCE_STORED,
          "a config from this firmware is used as it is");
    check(memcmp(&out, &stored, sizeof out) == 0, "and it is exactly what was stored");

    /* A configuration an earlier firmware wrote, with a table it can read. */
    config_v15_t old;
    memset(&old, 0, sizeof old);
    old.magic_header = CONFIG_MAGIC_HEADER;
    old.version = CONFIG_VERSION_V15;
    old.jump_threshold = 9001;
    set_valid_hotkeys(old.hotkeys);
    old.output[0].monitor_width = 2560;
    old.output[0].monitor_height = 1440;
    old.channel_paired = 1;
    seal_legacy(&old, offsetof(config_v15_t, checksum), offsetof(config_v15_t, checksum));

    /* Stored in a flash page that is a page larger than the old layout. */
    uint8_t page[CONFIG_FLASH_BYTES];
    memset(page, 0, sizeof page);
    memcpy(page, &old, sizeof old);
    check(config_resolve(page, sizeof page, &default_config, &out) == CONFIG_SOURCE_MIGRATED,
          "an older config is carried over, not dropped");
    check(out.jump_threshold == 9001 && out.channel_paired == 1 &&
              out.output[0].monitor_size[0].width == 2560 &&
              out.output[0].monitor_size[0].height == 1440,
          "and what the board runs with is the settings that were stored");
    check(config_is_valid(&out), "the config the board runs with validates");

    /* The same old bytes, but the table cannot be read: defaults. */
    config_v15_t broken = old;
    memset(broken.hotkeys, 0, sizeof broken.hotkeys);
    seal_legacy(&broken, offsetof(config_v15_t, checksum), offsetof(config_v15_t, checksum));
    check(config_resolve(&broken, sizeof broken, &default_config, &out) == CONFIG_SOURCE_DEFAULTS,
          "an old config whose hotkey table cannot be read falls back to the defaults");

    /* A version 16 configuration. */
    config_v16_t v16;
    memset(&v16, 0, sizeof v16);
    v16.magic_header = CONFIG_MAGIC_HEADER;
    v16.version = CONFIG_VERSION_V16;
    v16.jump_threshold = 313;
    set_valid_hotkeys(v16.hotkeys);
    v16.output[1].monitor_size[2] = (dh_monitor_size_t){3440, 1440};
    seal_legacy(&v16, offsetof(config_v16_t, checksum), offsetof(config_v16_t, checksum));
    check(config_resolve(&v16, sizeof v16, &default_config, &out) == CONFIG_SOURCE_MIGRATED,
          "a version 16 config is carried over");
    check(out.jump_threshold == 313 && out.output[1].monitor_size[2].width == 3440 &&
              out.output[1].monitor_size[2].height == 1440,
          "with its per-screen sizes");

    /* Erased flash, and nothing at all. */
    uint8_t erased[CONFIG_FLASH_BYTES];
    memset(erased, 0xff, sizeof erased);
    check(config_resolve(erased, sizeof erased, &default_config, &out) == CONFIG_SOURCE_DEFAULTS,
          "an erased sector falls back to the defaults");
    check(config_resolve(NULL, 0, &default_config, &out) == CONFIG_SOURCE_DEFAULTS,
          "no stored bytes at all fall back to the defaults");

    /* A configuration this firmware wrote, with a table that cannot be read. */
    config_t bad_table = stored;
    memset(bad_table.hotkeys, 0, sizeof bad_table.hotkeys);
    config_seal(&bad_table);
    check(config_resolve(&bad_table, sizeof bad_table, &default_config, &out) ==
              CONFIG_SOURCE_DEFAULTS,
          "a stored config with an unreadable hotkey table falls back to the defaults");
}

int main(void) {
    test_v15_keeps_settings();
    test_v16_keeps_per_screen_sizes();
    test_refuses_what_it_cannot_read();
    test_v17_keeps_its_settings_and_gains_no_second_seam();
    test_what_the_board_runs_with();

    if (failures) {
        fprintf(stderr, "%d config migration check(s) failed\n", failures);
        return 1;
    }
    puts("config_migrate_test: ok");
    return 0;
}
