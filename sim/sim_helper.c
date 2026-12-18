/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The capture at channel_lifecycle_emit_config, and the bridges the C++ side
 * needs to reach the board's own code.
 *
 * sim/CMakeLists.txt compiles channel_lifecycle.c with its emit_config renamed,
 * so the definition here is the one the rest of the firmware calls. Unarmed it
 * forwards to the renamed original: the other scenarios see the firmware
 * exactly as it is.
 */

#include <stdio.h>
#include <string.h>

#include "main.h"
#include "config.h"
#include "channel_lifecycle.h"
#include "sim_hw.h"
#include "sim_helper.h"

/* The firmware's own function, renamed when channel_lifecycle.c is compiled. */
bool channel_lifecycle_emit_config_fw(channel_lifecycle *c, uint8_t type, const uint8_t *body,
                                      size_t length, uint32_t now);

static bool capturing;
static bool have_reply;
static uint8_t reply_type;
static uint8_t reply_body[32];
static size_t reply_length;

bool channel_lifecycle_emit_config(channel_lifecycle *c, uint8_t type, const uint8_t *body,
                                   size_t length, uint32_t now) {
    if (!capturing)
        return channel_lifecycle_emit_config_fw(c, type, body, length, now);
    reply_type = type;
    reply_length = length <= sizeof reply_body ? length : sizeof reply_body;
    if (reply_body != body && reply_length)
        memcpy(reply_body, body, reply_length);
    have_reply = true;
    return true;
}

/* How many checks the C++ half ran, so the harness can say what it covered. */
static int checks_run;

void sim_helper_note_check(void) { checks_run++; }

int sim_helper_check_count(void) { return checks_run; }

void sim_helper_capture(bool on) {
    capturing = on;
    if (!on)
        have_reply = false;
}

int sim_helper_ask(uint8_t type, const uint8_t *body, size_t length) {
    have_reply = false;
    /* The firmware's own entry point for a config frame on the session
       (src/channel.c's channel_lifecycle_config_frame). */
    channel_lifecycle_config_frame(&global_state, type, body, length);
    return have_reply ? (int)reply_length : -1;
}

bool sim_helper_reply(uint8_t *type, uint8_t *body, size_t capacity, size_t *length) {
    if (!have_reply || capacity < reply_length)
        return false;
    *type = reply_type;
    memcpy(body, reply_body, reply_length);
    *length = reply_length;
    return true;
}

#include "dh_crc32.h"
#include "config_store.h"

static dh_hotkey_t saved_hotkeys[DH_HOTKEY_ACTION_COUNT];
static bool hotkeys_broken;

bool sim_helper_blinked(void) { return global_state.blinks_left > 0; }

bool sim_helper_bootsel_requested(void) { return global_state.bootsel_requested; }

bool sim_helper_paired(void) { return global_state.config.channel_paired; }

void sim_helper_break_hotkeys(bool broken) {
    if (broken) {
        if (!hotkeys_broken)
            memcpy(saved_hotkeys, global_state.config.hotkeys, sizeof saved_hotkeys);
        /* A binding with neither a modifier nor a key is not one to store, so
           the board's own table check says no. */
        global_state.config.hotkeys[0].modifier = 0;
        global_state.config.hotkeys[0].key_count = 0;
    } else if (hotkeys_broken) {
        memcpy(global_state.config.hotkeys, saved_hotkeys, sizeof saved_hotkeys);
    }
    hotkeys_broken = broken;
}

bool sim_helper_image_dirty(void) { return global_state.fw.image_dirty; }

bool sim_helper_reboot_requested(void) { return global_state.reboot_requested; }

/* Stand another transport in the board: the source the firmware records for a
   pull or a UF2 drop, with the flag that says one is running. */
void sim_helper_force_upgrade(uint8_t source) {
    global_state.fw.upgrade_in_progress = true;
    global_state.fw.source = (fw_upgrade_source_t)source;
}

void sim_helper_clear_upgrade(void) {
    global_state.fw.upgrade_in_progress = false;
    global_state.fw.source = FW_UPGRADE_SOURCE_NONE;
    global_state.fw.image_dirty = false;
}

uint32_t sim_helper_flash_checksum(void) {
    return dh_crc32(sim_flash() + FLASH_LAYOUT_CONFIG_OFFSET, FLASH_LAYOUT_CONFIG_LEN);
}

bool sim_helper_state(uint8_t id, uint8_t *value, uint8_t *length) {
    const field_map_t *map = get_field_map_entry(id);
    if (map == NULL)
        return false;
    memcpy(value, ((const uint8_t *)&global_state) + map->offset, map->len);
    *length = map->len;
    return true;
}
