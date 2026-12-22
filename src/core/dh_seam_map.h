/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once

#include <stdbool.h>
#include <stdint.h>

#define DH_SEAM_RANGE_CAPACITY 4u
#define DH_SEAM_POSITION_MAX UINT16_MAX
#define DH_SEAM_CONFIG_FIELD_A_BASE 140u
#define DH_SEAM_CONFIG_FIELD_B_BASE 152u
/* The seam switch, one byte, both outputs: 1 keeps the same distance down the
   screen across the seam in pixels. It sits past the per-screen monitor
   fields (170-205) so those blocks stay contiguous. */
#define DH_SEAM_PIXEL_ALIGN_FIELD 206u
/* Which height a slip carries between this computer's own screens
   (dh_screen_geometry.h: DH_SLIP_MODE_MIRROR / _LEVEL / _SCALE). One byte for
   both outputs; zero is the mirror every stored configuration holds. */
#define DH_SLIP_MODE_FIELD 225u

/* Each output's two seams (v1.4, config version 18). A seam is a direction
   toward the other computer, plus which screen of this computer it is on and
   which screen of the other computer the cursor lands on, so a layout that
   meets the other computer on two sides (right and below, say) can be
   expressed. Field ids are free ones: 4-9 belong to the legacy page controls
   and 136-139 are unused, while 24-39 / 54-69 are the keymap chunks. */
#define DH_SEAM_EDGE_FIELD_A_BASE 207u /* screen, target screen, second direction, its screen, its target */
#define DH_SEAM_EDGE_FIELD_B_BASE 212u
#define DH_SEAM_EDGE_FIELD_COUNT 5u
/* Which crossing direction each seam range answers to: 4 segments an output,
   because a range now belongs to one of the two seams rather than to "the"
   seam. */
#define DH_SEAM_RANGE_DIR_FIELD_A_BASE 217u
#define DH_SEAM_RANGE_DIR_FIELD_B_BASE 221u

/* One seam segment: which crossing direction it answers to, which screen of
   this computer's chain it sits on, and where along that edge it starts and
   ends. `direction` was `_reserved` until v1.4 — configurations written
   before it carry zero, which cannot match any direction, so the migration
   fills it in from the output's border direction (the one seam there was). */
typedef struct {
    uint8_t screen_index;
    uint8_t direction;
    uint16_t start;
    uint16_t end;
} dh_seam_range_t;

typedef struct {
    uint8_t segment;
    uint16_t position;
} dh_seam_hit_t;

typedef enum {
    DH_SEAM_CROSSING_LEGACY,
    DH_SEAM_CROSSING_MAPPED,
    DH_SEAM_CROSSING_BLOCKED,
} dh_seam_crossing_kind_t;

typedef struct {
    uint8_t screen_index;
    uint16_t position;
} dh_seam_entry_t;

int32_t dh_seam_map_coordinate(int32_t position, int32_t source_start, int32_t source_end,
                               int32_t target_start, int32_t target_end);

bool dh_seam_map_is_configured(const dh_seam_range_t ranges[DH_SEAM_RANGE_CAPACITY]);
bool dh_seam_cross(const dh_seam_range_t ranges[DH_SEAM_RANGE_CAPACITY], uint8_t direction,
                   uint32_t screen_index, uint16_t position, dh_seam_hit_t *hit);
bool dh_seam_entry(const dh_seam_range_t ranges[DH_SEAM_RANGE_CAPACITY],
                   uint8_t segment, uint16_t position, uint16_t *entry);
dh_seam_crossing_kind_t dh_seam_resolve_crossing(
    const dh_seam_range_t source[DH_SEAM_RANGE_CAPACITY],
    const dh_seam_range_t target[DH_SEAM_RANGE_CAPACITY], uint8_t direction,
    uint32_t source_screen_index, uint32_t source_screen_count, uint32_t target_screen_count,
    uint16_t source_position, dh_seam_entry_t *entry);
