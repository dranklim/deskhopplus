/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once

#include <stdbool.h>
#include <stdint.h>

#include "screen.h"

/*
 * One monitor's geometry, per screen (config version 16 and 17).
 *
 * Two questions the board answers about the screen the cursor is on or lands
 * on, without a helper:
 *
 *  - how many pixels the board's copy of Windows' pointer maths works on
 *    (#312), and
 *  - where a point on one screen of a chain lands on the next screen when the
 *    two are not the same size or not level (#313).
 */

/*
 * The pixel size of one screen.
 *
 * Returns the axis's monitor size in pixels when the board does that maths
 * for this output: a Windows output with a saved pointer speed. Otherwise 0,
 * and the caller keeps its own estimate.
 *
 * `screen` is a screen number, 1 being the main screen. A screen left at 0
 * uses the main screen's size, and so does a screen number past the last one
 * that has a size of its own.
 */
int32_t dh_screen_pixels(const output_t *output, bool vertical, uint32_t screen);

/*
 * The coordinate to keep across the chain: `units` (0..MAX_SCREEN_COORD, on the
 * axis perpendicular to the chain) on `from_screen`, carried to `to_screen`.
 *
 * The OS keeps the cursor at the same place across the chain, measured from
 * the screens' own edges, so a point on a 1080-high screen lands on the same
 * distance from the top of the next screen, and is clamped to that screen's
 * top or bottom when the two do not overlap there at all. Screens the same
 * size and level carry the coordinate over untouched, as they always have.
 *
 * `chain_vertical` is the chain's axis (dh_direction_is_vertical of the
 * direction the screens are laid out in): a left/right chain carries y, a
 * top/bottom chain carries x.
 */
int32_t dh_screen_chain_keep(const output_t *output, uint32_t from_screen, uint32_t to_screen,
                             bool chain_vertical, int32_t units);
