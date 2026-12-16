/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once

#include <stdbool.h>
#include <stdint.h>

#include "screen.h"

/*
 * The pixel size of one screen, for the pointer maths the board copies from
 * Windows (#312).
 *
 * Returns the axis's monitor size in pixels when the board does that maths
 * for this output: a Windows output with a saved pointer speed. Otherwise 0,
 * and the caller keeps its own estimate.
 *
 * `screen` is a screen number, 1 being the main screen (config version 16).
 * A screen left at 0 uses the main screen's size, and so does a screen number
 * past the last one that has a size of its own.
 */
int32_t dh_screen_pixels(const output_t *output, bool vertical, uint32_t screen);
