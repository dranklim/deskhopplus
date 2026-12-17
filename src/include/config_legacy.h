/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * Configurations from earlier firmware, frozen as they sit in flash.
 *
 * Bumping CURRENT_CONFIG_VERSION is how a layout change stops old bytes being
 * read as new ones — but it also used to mean every setting and the pairing
 * were lost on the upgrade. These copies are what an upgrade needs to read
 * those bytes: the old layout, unchanged, field for field, and no more part of
 * anything else. Nothing writes them; config_migrate.c reads a stored
 * configuration through them and translates it to the current layout.
 *
 * Do not edit them to match the current structures. They are history, and the
 * sizes asserted below are the whole proof that they still are.
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>

#include "config_layout.h"

#define CONFIG_VERSION_V15 15u
#define CONFIG_VERSION_V16 16u
#define CONFIG_VERSION_V17 17u

/* ---- version 15: one monitor size per output, and no offsets ---- */

/* Version 15: one monitor size per output (monitor_width / monitor_height). */
typedef struct {
    uint32_t number;
    uint32_t screen_count;
    uint32_t screen_index;
    int32_t speed_x;
    int32_t speed_y;
    border_size_t border;
    uint8_t os;
    uint8_t chain_direction;
    uint8_t border_direction;
    uint8_t mouse_park_pos;
    uint8_t swap_ctrl_gui;
    uint8_t pointer_speed;
    dh_seam_range_t seam_ranges[DH_SEAM_RANGE_CAPACITY];
    dh_keymap_profile_t keymap;
    uint16_t monitor_width;
    uint16_t monitor_height;
    screensaver_t screensaver;
} output_v15_t;

typedef struct {
    uint32_t magic_header;
    uint32_t version;
    uint8_t force_mouse_boot_mode;
    uint8_t force_kbd_boot_protocol;
    uint8_t kbd_led_as_indicator;
    dh_hotkey_t hotkeys[DH_HOTKEY_ACTION_COUNT];
    uint8_t enable_acceleration;
    uint8_t enforce_ports;
    uint16_t jump_threshold;
    output_v15_t output[NUM_SCREENS];

    uint8_t channel_helper_key_id[DH_KEY_ID_SIZE];
    uint8_t channel_shared_secret[DH_P256_SHARED_SIZE];
    uint8_t channel_paired;

    uint8_t clip_block_a_to_b;
    uint8_t clip_block_b_to_a;

    uint8_t clip_cap_mb;

    uint8_t led_off_mode;
    uint8_t _led_pad;
    uint16_t led_off_sec;

    uint8_t sleep_sync;

    uint8_t sleep_idle_min;

    uint8_t _reserved[2];

    uint32_t checksum;
} config_v15_t;

/* Version 16: one monitor size per screen (monitor_size[7]), no offsets. */
typedef struct {
    uint32_t number;
    uint32_t screen_count;
    uint32_t screen_index;
    int32_t speed_x;
    int32_t speed_y;
    border_size_t border;
    uint8_t os;
    uint8_t chain_direction;
    uint8_t border_direction;
    uint8_t mouse_park_pos;
    uint8_t swap_ctrl_gui;
    uint8_t pointer_speed;
    dh_seam_range_t seam_ranges[DH_SEAM_RANGE_CAPACITY];
    dh_keymap_profile_t keymap;
    dh_monitor_size_t monitor_size[DH_MONITOR_SIZE_CAPACITY];
    screensaver_t screensaver;
} output_v16_t;

typedef struct {
    uint32_t magic_header;
    uint32_t version;
    uint8_t force_mouse_boot_mode;
    uint8_t force_kbd_boot_protocol;
    uint8_t kbd_led_as_indicator;
    dh_hotkey_t hotkeys[DH_HOTKEY_ACTION_COUNT];
    uint8_t enable_acceleration;
    uint8_t enforce_ports;
    uint16_t jump_threshold;
    output_v16_t output[NUM_SCREENS];

    uint8_t channel_helper_key_id[DH_KEY_ID_SIZE];
    uint8_t channel_shared_secret[DH_P256_SHARED_SIZE];
    uint8_t channel_paired;

    uint8_t clip_block_a_to_b;
    uint8_t clip_block_b_to_a;

    uint8_t clip_cap_mb;

    uint8_t led_off_mode;
    uint8_t _led_pad;
    uint16_t led_off_sec;

    uint8_t sleep_sync;

    uint8_t sleep_idle_min;

    uint8_t _reserved[2];

    uint32_t checksum;
} config_v16_t;

/* Version 17: per-screen sizes *and* offsets, and the seam switch. */
typedef struct {
    uint32_t number;
    uint32_t screen_count;
    uint32_t screen_index;
    int32_t speed_x;
    int32_t speed_y;
    border_size_t border;
    uint8_t os;
    uint8_t chain_direction;
    uint8_t border_direction;
    uint8_t mouse_park_pos;
    uint8_t swap_ctrl_gui;
    uint8_t pointer_speed;
    dh_seam_range_t seam_ranges[DH_SEAM_RANGE_CAPACITY];
    dh_keymap_profile_t keymap;
    dh_monitor_size_t monitor_size[DH_MONITOR_SIZE_CAPACITY];
    int16_t monitor_offset[DH_MONITOR_SIZE_CAPACITY];
    screensaver_t screensaver;
} output_v17_t;

typedef struct {
    uint32_t magic_header;
    uint32_t version;
    uint8_t force_mouse_boot_mode;
    uint8_t force_kbd_boot_protocol;
    uint8_t kbd_led_as_indicator;
    dh_hotkey_t hotkeys[DH_HOTKEY_ACTION_COUNT];
    uint8_t enable_acceleration;
    uint8_t enforce_ports;
    uint16_t jump_threshold;
    output_v17_t output[NUM_SCREENS];

    uint8_t channel_helper_key_id[DH_KEY_ID_SIZE];
    uint8_t channel_shared_secret[DH_P256_SHARED_SIZE];
    uint8_t channel_paired;

    uint8_t clip_block_a_to_b;
    uint8_t clip_block_b_to_a;

    uint8_t clip_cap_mb;

    uint8_t led_off_mode;
    uint8_t _led_pad;
    uint16_t led_off_sec;

    uint8_t sleep_sync;

    uint8_t sleep_idle_min;

    uint8_t seam_pixel_aligned;

    uint8_t _reserved[1];

    uint32_t checksum;
} config_v17_t;

/* The sizes these layouts had, checked. If any of them moved, the copy above
   stopped being the layout that firmware wrote and the migration silently
   reads the wrong bytes at the wrong offsets. */
_Static_assert(CONFIG_VERSION_V15 == 15 && CONFIG_VERSION_V16 == 16 && CONFIG_VERSION_V17 == 17,
               "a legacy layout carries the version it was stored with");
_Static_assert(sizeof(output_v17_t) == 208 && sizeof(config_v17_t) == 608,
               "the version 17 layout is not the size it was stored at");
_Static_assert(sizeof(output_v15_t) == 168 && sizeof(config_v15_t) == 528,
               "the version 15 layout is not the size it was stored at");
_Static_assert(sizeof(output_v16_t) == 192 && sizeof(config_v16_t) == 576,
               "the version 16 layout is not the size it was stored at");

/*
 * Translate a stored configuration into this firmware's layout.
 *
 * Returns true when `stored` held a configuration from an earlier version with
 * a valid checksum, and `out` is the same settings in today's layout, sealed
 * and ready to use. Returns false otherwise, and the caller falls back to its
 * defaults as it always has.
 *
 * Settings this firmware gained since the stored one are zero, which is what
 * each of them means: no per-screen sizes, screens level, the main screen's
 * size for every screen.
 *
 * Nothing here writes flash. A boot still does no flash write, and the
 * migration repeats on the next boot until a save stores the new layout.
 */
bool config_migrate_from(const void *stored, size_t length, config_t *out);
