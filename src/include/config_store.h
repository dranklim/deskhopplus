/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * Whether a stored configuration is one this firmware may use, and how one is
 * made valid. Split out of load_config/save_config (#74).
 *
 * The split is the point. Both halves of this arithmetic used to live inside
 * functions that read memory-mapped flash and called write_flash_page, so
 * neither could run on the host — and when the range they checksummed became
 * wrong, it was wrong *identically* in both directions, so every round trip
 * through the pair still agreed with itself and nothing failed. Every setting
 * was lost on every boot for as long as that lasted.
 *
 * Pure C11: no flash, no SDK, no I/O. tests/config_test.c is the gate.
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>

#include "config_layout.h"

/*
 * Stamp the checksum so this configuration will validate. What save_config
 * does immediately before writing the page.
 *
 * Idempotent: sealing an unchanged configuration twice leaves the same
 * checksum, because the checksum field is not part of what is summed.
 */
void config_seal(config_t *cfg);

/*
 * May this configuration be used? Magic, version and checksum, all three, and
 * all three because they fail differently: an erased or never-written sector
 * fails the magic, a config from another firmware fails the version, and a
 * disturbed one fails the checksum. A caller that gets false falls back to
 * defaults; it has nothing else it could usefully do, which is why this
 * answers a single question rather than reporting which check failed.
 */
bool config_is_valid(const config_t *cfg);

/*
 * What this firmware should run with, given the bytes in flash.
 *
 * The one decision load_config used to make inline, and the reason it is here:
 * a stored configuration is either this firmware's own, one an earlier layout
 * wrote (carried over, #313), or nothing usable at all — in which case the
 * caller's defaults are copied into `out` and the board starts fresh.
 *
 * The hotkey table is part of the answer in both of the first two cases: a
 * configuration whose table cannot be read is not one this firmware may use,
 * whatever else it holds.
 */
typedef enum {
    CONFIG_SOURCE_STORED,   /* the bytes in flash are this firmware's own */
    CONFIG_SOURCE_MIGRATED, /* an earlier layout, carried over to this one */
    CONFIG_SOURCE_DEFAULTS, /* nothing usable: the defaults in `out` */
} config_source_t;

config_source_t config_resolve(const void *stored, size_t length, const config_t *defaults,
                               config_t *out);
