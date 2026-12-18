/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The board's side of the helper's config frames, for the host harness.
 *
 * The firmware answers a config frame through channel_lifecycle_emit_config,
 * which seals it into the session and queues it for the USB port. There is no
 * session here (no helper, no USB host), so the harness takes the reply at that
 * point instead: sim_helper.c owns the symbol and passes everything else
 * straight through to the firmware's own function untouched.
 *
 * What that leaves is the firmware's whole decision: the field map, the value
 * the current configuration holds, the status a write answers with, whether a
 * Save is allowed. Only the sealing and the USB port are skipped, and those are
 * covered by the session tests.
 */

#pragma once

#include <stdbool.h>
#include <stdint.h>
#include <stddef.h>

/* Take config replies instead of emitting them. Off: everything goes to the
   firmware's own function, which is what the other scenarios rely on. */
void sim_helper_capture(bool on);

/* The frames the helper's own ConfigService sent, kept for the harness to read.
   sim_helper_ask returns the reply's length, or -1 when the board said nothing
   (a malformed frame is dropped rather than answered). */
int sim_helper_ask(uint8_t type, const uint8_t *body, size_t length);
bool sim_helper_reply(uint8_t *type, uint8_t *body, size_t capacity, size_t *length);

/* One field as the running configuration holds it now, read straight through
   the field map — what the board's state is, independent of any frame. */
bool sim_helper_state(uint8_t id, uint8_t *value, uint8_t *length);

/* What a service frame did, read out of the board's own state: the LED's
   blink queue, the BOOTSEL request, and whether the pairing survived (a wipe
   takes it). */
bool sim_helper_blinked(void);
bool sim_helper_bootsel_requested(void);
bool sim_helper_paired(void);

/* Break the running board's hotkey table (a Save is refused while it cannot be
   read), and put it back as it was. */
void sim_helper_break_hotkeys(bool broken);

/* A checksum of the configuration sector of the flash, to tell whether a Save
   that was refused wrote anything. */
uint32_t sim_helper_flash_checksum(void);

/* The image push's own state: whether a page of the running image has been
   written over it, and a way to stand a pull or a UF2 drop in the board's shoes
   so a push that arrives under one is refused. */
bool sim_helper_image_dirty(void);
/* The board's own restart request: sim_reboot_requested() is the harness's flag
   for reset_usb_boot, and this is global_state.reboot_requested. */
bool sim_helper_reboot_requested(void);
void sim_helper_force_upgrade(uint8_t source);
void sim_helper_clear_upgrade(void);

/* How many checks the C++ half ran. */
void sim_helper_note_check(void);
int sim_helper_check_count(void);

/* What the helper's ConfigService makes of it, in helper_config_sim.cpp. */
int helper_config_sim_checks(void);

/* sim_main.c: one boot, the way the board comes out of reset. */
void sim_boot(void);
