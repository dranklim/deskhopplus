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

/*
 * Can the OS carry the cursor from one screen of a chain to the next with a
 * relative report at this coordinate?
 *
 * Windows only moves a relatively driven cursor onto a neighbour of the screen
 * it is on; a report along the chain stops at the edge when the next screen has
 * no pixels at the cursor's coordinate across the chain. Two screens hung
 * wholly above and below one another share no row, so a cursor on one cannot be
 * moved to the other by relative motion at all, and the caller has to place it.
 *
 * `units` is the coordinate across the chain on `from_screen`, before
 * dh_screen_chain_keep carries it. True is also returned when either screen
 * has no size of its own, because default sizes and a default offset of 0
 * cannot prove the screens are level: the caller then waits for the next
 * report along the chain, as it does when the rows overlap, before asking the
 * helper to place the cursor.
 */
bool dh_screen_chain_shares_row(const output_t *output, uint32_t from_screen,
                                uint32_t to_screen, bool chain_vertical, int32_t units);

/*
 * The coordinate to keep when a cursor slips off one screen of a computer onto
 * another of its screens without crossing a seam — the answer named the screen
 * the OS dropped the cursor on, and the user is following it there.
 *
 * Where the two screens' rows overlap this is exactly dh_screen_chain_keep: the
 * OS keeps the row it was on. A screen hung wholly above or below another has
 * no row in common with it, and carrying the row over would clamp every point
 * to one line of the screen that took the cursor — the user slides off the
 * lower half of the monitor above and wants the upper half of the one below,
 * spread out, not its top row. So the two screens are read from the edge where
 * they come closest: the bottom of the screen that hangs above is the top of
 * the screen below it, and the distance from that edge scales by the two
 * heights.
 *
 * `chain_vertical` is the chain's axis, as dh_screen_chain_keep takes it.
 *
 * `mode` is the slip height the page stores (field DH_SLIP_MODE_FIELD):
 *
 *   DH_SLIP_MODE_MIRROR  the screen that took the cursor is read from the edge
 *                        facing the one it came off, and the distance scales by
 *                        the two heights. What the board does when the byte is
 *                        zero, which is every configuration written before this
 *                        setting existed.
 *   DH_SLIP_MODE_LEVEL   the row the OS kept — dh_screen_chain_keep — even
 *                        when the two screens have no row in common, which
 *                        clamps every point to one line of the screen below.
 *   DH_SLIP_MODE_SCALE   the whole edge of one screen onto the whole edge of
 *                        the other, whatever the two heights and however they
 *                        hang.
 */
#define DH_SLIP_MODE_MIRROR 0u
#define DH_SLIP_MODE_LEVEL 1u
#define DH_SLIP_MODE_SCALE 2u
int32_t dh_screen_slip_keep(const output_t *output, uint32_t from_screen, uint32_t to_screen,
                            bool chain_vertical, int32_t units, uint8_t mode);

/*
 * The coordinate to keep across the seam between the two computers: the same
 * distance down the screen in pixels, clamped to the screen it lands on, and
 * false when either screen has no size of its own (0) — a board with the sizes
 * unset keeps the mapping it had before the switch existed.
 *
 * Where dh_screen_chain_keep carries a point between two screens of one
 * computer, this carries it between the two computers. Same idea, one size
 * from each side: the OS keeps the cursor where the desk has it, so a point
 * 270 pixels down a 1080-high screen is 270 pixels down a 1440-high one, not
 * 360 (#29's hand-filled ranges did this by hand).
 *
 * `along_y` says which axis the coordinate runs on: true when the two
 * computers sit left/right of each other, so the seam is vertical, y is what
 * is carried and the screens' heights are what line up; false when they sit
 * above/below, where it is x and the widths.
 */
bool dh_seam_pixels_keep(const output_t *from, uint32_t from_screen, const output_t *to,
                         uint32_t to_screen, bool along_y, int32_t units, int32_t *kept);
