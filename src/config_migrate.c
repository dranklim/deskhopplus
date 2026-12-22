/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * An upgrade that keeps the settings (#313).
 *
 * A CURRENT_CONFIG_VERSION bump is what stops an old layout being read as the
 * new one, and it used to cost every setting and the pairing along with it.
 * Reading the old bytes through the frozen copies in config_legacy.h is what
 * makes the upgrade keep them: both layouts are known here, so the settings
 * are carried over field by field instead of being dropped.
 *
 * Pure C11: no flash, no SDK, no I/O, so tests/config_migrate_test.c is the
 * gate. Only load_config() reads flash, and only it decides what happens when
 * this answers false.
 */

#include "config_legacy.h"

#include <string.h>

#include "config_store.h"
#include "dh_crc32.h"

/* The two words every layout opens with, so a stored configuration can say
   which layout it is before anything assumes one. */
typedef struct {
    uint32_t magic_header;
    uint32_t version;
} config_head_t;

/* Carries every field both layouts share, by name, so a mistake is a compile
   error rather than a setting copied from the wrong offset. */
#define CARRY(a, b, field) ((a)->field = (b)->field)

#define CARRY_CONFIG_COMMON(to, from)                                                              \
    do {                                                                                           \
        CARRY(to, from, force_mouse_boot_mode);                                                              \
        CARRY(to, from, force_kbd_boot_protocol);                                                            \
        CARRY(to, from, kbd_led_as_indicator);                                                               \
        memcpy((to)->hotkeys, (from)->hotkeys, sizeof (to)->hotkeys);                              \
        CARRY(to, from, enable_acceleration);                                                                \
        CARRY(to, from, enforce_ports);                                                                      \
        CARRY(to, from, jump_threshold);                                                                     \
        CARRY(to, from, channel_paired);                                                                     \
        memcpy((to)->channel_helper_key_id, (from)->channel_helper_key_id,                         \
               sizeof (to)->channel_helper_key_id);                                                \
        memcpy((to)->channel_shared_secret, (from)->channel_shared_secret,                          \
               sizeof (to)->channel_shared_secret);                                                \
        CARRY(to, from, clip_block_a_to_b);                                                                  \
        CARRY(to, from, clip_block_b_to_a);                                                                  \
        CARRY(to, from, clip_cap_mb);                                                                        \
        CARRY(to, from, led_off_mode);                                                                       \
        CARRY(to, from, _led_pad);                                                                           \
        CARRY(to, from, led_off_sec);                                                                        \
        CARRY(to, from, sleep_sync);                                                                         \
        CARRY(to, from, sleep_idle_min);                                                                     \
        /* Both versions this reads predate the slip mode, so the byte stays the \
           zero the migration memset left: the mirror. */                                                  \
    } while (0)

/* The per-output settings every version has held, in the same names. */
#define CARRY_OUTPUT_COMMON(to, from)                                                              \
    do {                                                                                           \
        CARRY(to, from, number);                                                                             \
        CARRY(to, from, screen_count);                                                                       \
        CARRY(to, from, screen_index);                                                                       \
        CARRY(to, from, speed_x);                                                                            \
        CARRY(to, from, speed_y);                                                                            \
        (to)->border = (from)->border;                                                             \
        CARRY(to, from, os);                                                                                 \
        CARRY(to, from, chain_direction);                                                                    \
        CARRY(to, from, border_direction);                                                                   \
        CARRY(to, from, mouse_park_pos);                                                                     \
        CARRY(to, from, swap_ctrl_gui);                                                                      \
        CARRY(to, from, pointer_speed);                                                                      \
        memcpy((to)->seam_ranges, (from)->seam_ranges, sizeof (to)->seam_ranges);                  \
        (to)->keymap = (from)->keymap;                                                             \
        (to)->screensaver = (from)->screensaver;                                                   \
    } while (0)

static void migrate_output_from_v15(output_t *to, const output_v15_t *from) {
    CARRY_OUTPUT_COMMON(to, from);
    /* One size per output became one per screen: it is the main screen's, and
       the others follow it until someone fills them in. */
    to->monitor_size[0].width = from->monitor_width;
    to->monitor_size[0].height = from->monitor_height;
}

static void migrate_output_from_v16(output_t *to, const output_v16_t *from) {
    CARRY_OUTPUT_COMMON(to, from);
    memcpy(to->monitor_size, from->monitor_size, sizeof to->monitor_size);
}

/*
 * Before v1.4 there was one seam an output, so every seam range answered to
 * that output's border direction. The byte the direction now lives in was
 * `_reserved`, which every stored configuration holds as zero — zero matches
 * no crossing direction, so the ranges would go dead unless the migration
 * hands them the one direction there was.
 */
static void hand_seam_ranges_the_one_direction(output_t *output) {
    for (unsigned int i = 0; i < DH_SEAM_RANGE_CAPACITY; i++) {
        dh_seam_range_t *range = &output->seam_ranges[i];
        const bool configured = range->screen_index != 0 && range->start < range->end;
        range->direction = configured ? output->border_direction : 0;
    }
}

static void migrate_output_from_v17(output_t *to, const output_v17_t *from) {
    CARRY_OUTPUT_COMMON(to, from);
    memcpy(to->monitor_size, from->monitor_size, sizeof to->monitor_size);
    memcpy(to->monitor_offset, from->monitor_offset, sizeof to->monitor_offset);
    /* One seam then, and it named no screens: zero keeps the rule it had. */
    hand_seam_ranges_the_one_direction(to);
}

/* Does this stored configuration still add up? Read through the layout it was
   written with, over the bytes that layout checksummed. */
static bool legacy_checksum_holds(const void *stored, size_t checked, uint32_t checksum) {
    return dh_crc32(stored, checked) == checksum;
}

bool config_migrate_from(const void *stored, size_t length, config_t *out) {
    if (!stored || !out || length < sizeof(config_head_t))
        return false;

    config_head_t head;
    memcpy(&head, stored, sizeof head);
    if (head.magic_header != CONFIG_MAGIC_HEADER || head.version == CURRENT_CONFIG_VERSION)
        return false;

    memset(out, 0, sizeof *out);
    out->magic_header = CONFIG_MAGIC_HEADER;
    out->version = CURRENT_CONFIG_VERSION;

    switch (head.version) {
        case CONFIG_VERSION_V15: {
            if (length < sizeof(config_v15_t))
                return false;
            config_v15_t old;
            memcpy(&old, stored, sizeof old);
            if (!legacy_checksum_holds(&old, offsetof(config_v15_t, checksum), old.checksum))
                return false;
            CARRY_CONFIG_COMMON(out, &old);
            for (unsigned int i = 0; i < NUM_SCREENS; i++) {
                migrate_output_from_v15(&out->output[i], &old.output[i]);
                hand_seam_ranges_the_one_direction(&out->output[i]);
            }
            break;
        }
        case CONFIG_VERSION_V16: {
            if (length < sizeof(config_v16_t))
                return false;
            config_v16_t old;
            memcpy(&old, stored, sizeof old);
            if (!legacy_checksum_holds(&old, offsetof(config_v16_t, checksum), old.checksum))
                return false;
            CARRY_CONFIG_COMMON(out, &old);
            for (unsigned int i = 0; i < NUM_SCREENS; i++) {
                migrate_output_from_v16(&out->output[i], &old.output[i]);
                hand_seam_ranges_the_one_direction(&out->output[i]);
            }
            break;
        }
        case CONFIG_VERSION_V17: {
            if (length < sizeof(config_v17_t))
                return false;
            config_v17_t old;
            memcpy(&old, stored, sizeof old);
            if (!legacy_checksum_holds(&old, offsetof(config_v17_t, checksum), old.checksum))
                return false;
            CARRY_CONFIG_COMMON(out, &old);
            out->seam_pixel_aligned = old.seam_pixel_aligned;
            for (unsigned int i = 0; i < NUM_SCREENS; i++)
                migrate_output_from_v17(&out->output[i], &old.output[i]);
            break;
        }
        default:
            return false;
    }

    config_seal(out);
    return true;
}
