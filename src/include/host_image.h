/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The firmware image a helper pushes over its own session (docs/protocol.md
 * 0x1C / 0x1D).
 *
 * Why a third way to receive an image: the pull asks a newer peer board for it
 * a word at a time over the inter-board link, and the UF2 drop takes it from
 * the host as blocks on the disk that only exists in config mode. Both need
 * something of the user — a peer already on the new image, or the chord, a
 * reboot and a mounted drive. A push is the same page writer and the same
 * end-to-end CRC as those two, with the helper as the source, so updating the
 * pair costs nothing but the file.
 *
 * What it deliberately does *not* do is decide that a half-written image is
 * acceptable: the moment a page of the running image is overwritten, image_dirty
 * says so, and the same rule that governs the other two transports calls for ROM
 * recovery if this one stops. `fw_upgrade_must_recover` carries that rule and
 * knows a push has no peer to repair it.
 */

#pragma once

#include "dh_config_frame.h"
#include "structs.h"

typedef struct {
    /* The kind the frame asked about, echoed, so the helper can tell the answer
       to its finish from the answer to a page. */
    uint8_t kind;
    /* Where the board's image now stands: the offset of the next page wanted.
       Every answer carries it, so the helper never needs a timeout to stay in
       step with a push that is behind it. */
    uint32_t offset;
    dh_cfg_status status;
} host_image_answer;

/* One CFG_IMAGE frame (begin, a run of whole pages, or the finish). Fills
   `answer`; never reboots, recovers or aborts on its own — begin/finish set the
   board's own flags and the tasks act on them. */
void host_image_frame(device_t *state, const uint8_t *body, size_t length,
                      host_image_answer *answer);
