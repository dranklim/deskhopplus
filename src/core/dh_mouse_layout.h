/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/* Pure mouse-layout decisions shared by firmware and host tests (#24). */
#pragma once

#include <stdbool.h>
#include <stdint.h>

typedef enum {
    DH_DIRECTION_NONE = 0,
    DH_DIRECTION_LEFT = 1,
    DH_DIRECTION_RIGHT = 2,
    DH_DIRECTION_TOP = 4,
    DH_DIRECTION_BOTTOM = 5,
} dh_direction_t;

/*
 * How one computer's screens sit relative to each other and to the other
 * computer.
 *
 * A computer can meet the other one on **two** sides — one to its right and
 * one below it, say — so there are two seams, `border_direction` and
 * `border_direction_2` (DH_DIRECTION_NONE when there is only one, which is
 * every configuration written before v1.4).
 *
 * `border_screen` / `border_screen_2` say which screen of the chain a seam is
 * on, counted from 1; **zero keeps the rule a single seam always had**: the
 * seam is at screen 1, or at any screen when it runs across the chain rather
 * than along it (the T-shaped layouts of v1.3).
 */
typedef struct {
    dh_direction_t chain_direction;
    dh_direction_t border_direction;
    dh_direction_t border_direction_2;
    uint8_t border_screen;
    uint8_t border_screen_2;
} dh_mouse_layout_t;

typedef struct {
    int32_t x;
    int32_t y;
} dh_mouse_coordinates_t;

typedef enum {
    DH_MOUSE_TRANSITION_NONE = 0,
    DH_MOUSE_TRANSITION_OUTPUT,
    DH_MOUSE_TRANSITION_CHAIN_BACK,
    DH_MOUSE_TRANSITION_CHAIN_FORWARD,
} dh_mouse_transition_t;

dh_direction_t dh_opposite_direction(dh_direction_t direction);
bool dh_direction_is_vertical(dh_direction_t direction);
bool dh_mouse_reports_are_relative(bool relative_mouse, bool gaming_mode);
int32_t dh_mouse_along_seam(dh_direction_t border_direction,
                            dh_mouse_coordinates_t pointer);

dh_mouse_transition_t dh_mouse_transition_for(
    const dh_mouse_layout_t *layout,
    uint32_t screen_index,
    uint32_t screen_count,
    dh_direction_t movement);

uint16_t dh_mouse_jump_threshold_for(
    const dh_mouse_layout_t *layout,
    uint32_t screen_index,
    uint32_t screen_count,
    dh_direction_t movement,
    uint16_t configured_threshold);

uint32_t dh_mouse_next_screen_index(dh_mouse_transition_t transition, uint32_t screen_index);
int32_t dh_mouse_park_coordinate(
    uint8_t park_position, int32_t previous, int32_t minimum, int32_t maximum);
dh_mouse_coordinates_t dh_mouse_hidden_coordinates(
    dh_direction_t direction,
    uint8_t park_position,
    dh_mouse_coordinates_t pointer,
    int32_t minimum,
    int32_t maximum);
dh_mouse_coordinates_t dh_mouse_entry_coordinates(
    dh_direction_t direction,
    dh_mouse_coordinates_t pointer,
    int32_t minimum,
    int32_t maximum);
dh_mouse_coordinates_t dh_mouse_edge_coordinates(
    dh_direction_t direction,
    dh_mouse_coordinates_t pointer,
    int32_t minimum,
    int32_t maximum);
dh_mouse_coordinates_t dh_mouse_nudge(dh_direction_t direction, int32_t distance);
