/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * deskhopplus — configuration validation. See include/config_store.h.
 */

#include "config_store.h"

#include <string.h>

#include "config_legacy.h"

#include "dh_crc32.h"
#include "dh_hotkey.h"

/*
 * Everything ahead of the checksum, derived from offsetof rather than from
 * sizeof (#74). `sizeof(config_t) - sizeof(uint32_t)` looks equivalent and is
 * not: it excludes the checksum only while the checksum happens to be the last
 * four bytes of the struct, and adding a field can round config_t up and leave
 * padding *behind* it. offsetof is correct whatever the alignment leaves over,
 * and the static assertion in config_layout.h refuses the layout where the two
 * would disagree.
 *
 * dh_crc32 rather than the firmware's own calc_crc32: the two are the same
 * IEEE CRC32 and produce identical output (verified over random buffers before
 * the swap), and this one is already free of the firmware's flash headers,
 * which is what lets this file be compiled for the host at all.
 */
static uint32_t config_checksum(const config_t *cfg) {
    return dh_crc32((const uint8_t *)cfg, offsetof(config_t, checksum));
}

void config_seal(config_t *cfg) {
    cfg->checksum = config_checksum(cfg);
}

bool config_is_valid(const config_t *cfg) {
    return cfg->magic_header == CONFIG_MAGIC_HEADER && cfg->version == CURRENT_CONFIG_VERSION &&
           cfg->checksum == config_checksum(cfg);
}

/* Is this configuration one the board may run with? Valid, and with a hotkey
   table it can read. */
static bool config_is_usable(const config_t *cfg) {
    return config_is_valid(cfg) && dh_hotkey_table_is_valid(cfg->hotkeys, DH_HOTKEY_ACTION_COUNT);
}

config_source_t config_resolve(const void *stored, size_t length, const config_t *defaults,
                               config_t *out) {
    memset(out, 0, sizeof *out);

    if (stored && length >= sizeof(config_t)) {
        memcpy(out, stored, sizeof *out);
        if (config_is_usable(out))
            return CONFIG_SOURCE_STORED;
    }

    config_t migrated;
    /* Not gated on this layout's own size: an earlier layout is shorter than
       this one, and the migration checks the length the version it finds
       claims. */
    if (stored && config_migrate_from(stored, length, &migrated) && config_is_usable(&migrated)) {
        *out = migrated;
        return CONFIG_SOURCE_MIGRATED;
    }

    if (defaults)
        *out = *defaults;
    return CONFIG_SOURCE_DEFAULTS;
}
