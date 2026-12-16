/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/* The board's copy of Windows' pointer maths (#312, ADR-0017). On a Windows
 * monitor past the main one, with no helper, Windows moves the cursor and the
 * board keeps an estimate of where it went. Windows moves each relative
 * report by counts × its pointer speed's multiplier, in whole pixels, toward
 * zero, and keeps the part-pixel for the next report, so a slow hand still
 * creeps the cursor at a low pointer speed and keeps its full speed at a high
 * one. That is what the hardware showed. */
#pragma once

#include <stdbool.h>
#include <stdint.h>

/* Windows' pointer speed multipliers, steps 1–20, Enhance pointer precision
   off, in 1/32. Step 10 is ×1. The config page reads this list at render. */
#define DH_WINDOWS_POINTER_MULT32 \
    {1, 2, 4, 8, 12, 16, 20, 24, 28, 32, 40, 48, 56, 64, 72, 80, 88, 96, 104, 112}
#define DH_WINDOWS_POINTER_STEPS 20u

/* Config field ids of each output's pointer speed, monitor width and height,
   in that order. The config page reads them from here. */
#define DH_WINDOWS_POINTER_FIELD_A_BASE 164u
#define DH_WINDOWS_POINTER_FIELD_B_BASE 167u

/* Per-screen monitor sizes for screens 2–7: width then height, two ids a
   screen, six screens. Screen 1 keeps the ids above, and a size left at zero
   means the screen uses the main screen's size. The config page reads these
   bases from here too. */
#define DH_WINDOWS_MONITOR_FIELD_A_BASE 170u
#define DH_WINDOWS_MONITOR_FIELD_B_BASE 182u
/* Where screens 2-7 sit across the chain, in pixels from the main screen's own
   start (#313): one id a screen, an int16, six a computer. */
#define DH_WINDOWS_MONITOR_OFFSET_FIELD_A_BASE 194u
#define DH_WINDOWS_MONITOR_OFFSET_FIELD_B_BASE 200u
#define DH_WINDOWS_MONITOR_FIELDS_PER_SCREEN 2u
/* Six screens past the main one; screen.h's DH_MONITOR_SIZE_CAPACITY is the
   same 7. protocol.c asserts the two, since this header is compiled without
   screen.h on the host. */
#define DH_WINDOWS_MONITOR_SCREENS 6u

/* True when `step` is a Windows pointer speed, 1–20; 0 is not set. */
bool dh_windows_pointer_speed_is_set(uint8_t step);

/* How far `counts` move the estimate at `position` (board units) on an axis
 * `pixels` long, at Windows pointer speed `step` (1–20), in board units.
 * Monitors repeat past either edge, each 32768 units, so a position or a
 * result past an edge is on the next monitor along, as the real cursor is.
 * `part_pixel` is the part-pixel Windows keeps for this axis, in 1/32 pixel.
 * With no step (0, or out of range) or no pixels saved, it
 * is today's estimate: counts × `speed`. */
int32_t dh_windows_estimate_offset(int32_t position, int32_t counts, uint8_t step,
                                   uint16_t pixels, int32_t speed, int8_t *part_pixel);

/* Whole pixels one count can move Windows' cursor at pointer speed `step`,
 * rounded up, or 0 when `step` is not 1–20. */
int32_t dh_windows_pixels_per_count(uint8_t step);

/* The fewest counts that move Windows' cursor at least `pixels` pixels at
 * pointer speed `step` from no part-pixel (a kept one the other way can cost
 * a pixel), or 0 when `step` is not 1–20. */
int32_t dh_windows_counts_for_pixels(int32_t pixels, uint8_t step);

/* The counts whose move comes nearest `pixels` (signed) at pointer speed
 * `step`, with `part_pixel` (1/32 pixel) already kept, or 0 when `step` is
 * not 1–20. One count can move several pixels, so it can still miss. */
int32_t dh_windows_counts_nearest(int32_t pixels, uint8_t step, int8_t part_pixel);
