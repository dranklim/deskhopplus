/*
 * This file is part of DeskHop (https://github.com/hrvach/deskhop).
 * Copyright (c) 2025 Hrvoje Cavrak
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, version 3.
 *
 * See the file LICENSE for the full license text.
 * Modified by Derek Reynolds, 2026, for deskhopplus.
 */
#pragma once

#include <stdint.h>

#include "dh_keymap.h"
#include "dh_mouse_layout.h"
#include "dh_seam_map.h"
#include "dh_windows_pointer.h"


/*==============================================================================
 *  Constants
 *==============================================================================*/

#define MAX_SCREEN_COORD 32767
#define MIN_SCREEN_COORD 0

enum os_type_e {
    LINUX   = 1,
    MACOS   = 2,
    WINDOWS = 3,
    ANDROID = 4,
    OTHER   = 255,
};

#define DEFAULT_CTRL_GUI_SWAP(os) ((os) == MACOS)

/*==============================================================================
 *  Data Structures
 *==============================================================================*/

typedef struct {
    int start;
    int end;
} border_size_t;

typedef struct {
    uint8_t mode;
    uint8_t only_if_inactive;
    uint64_t idle_time_us;
    uint64_t max_time_us;
} screensaver_t;

/* One monitor's pixel size, for Windows' pointer maths (#312). A computer may
   hold up to seven monitors, each with its own resolution, so the size is
   per screen rather than per output. Index 0 is screen 1 (the main screen),
   index n is screen n+1. A screen left at 0 uses the main screen's size, so a
   computer whose monitors are all alike only fills one entry. */
#define DH_MONITOR_SIZE_CAPACITY 7u

typedef struct {
    uint16_t width;
    uint16_t height;
} dh_monitor_size_t;

/* Where a screen sits across the chain, in pixels from the main screen's own
   start on that axis (index 0 is the main screen, index n is screen n+1).
   Windows and macOS keep the cursor at the same height when it crosses onto
   the next screen of a chain, so two screens of different heights or hung at
   different heights put it somewhere the board has to work out (#313). The
   axis is the one the chain does not run along: y for a left/right chain, x
   for a top/bottom one. A zero offset means level with the main screen, and a
   screen with no size uses the main screen's size as well. */
#define DH_MONITOR_OFFSET_LIMIT 16384

typedef struct {
    uint32_t number;           // Number of this output (e.g. OUTPUT_A = 0 etc)
    uint32_t screen_count;     // How many monitors per output (e.g. Output A is Windows with 3 monitors)
    uint32_t screen_index;     // Current active screen
    int32_t speed_x;           // Mouse speed per output, in direction X
    int32_t speed_y;           // Mouse speed per output, in direction Y
    border_size_t border;      // Screen border size/offset to keep cursor at same height when switching
    uint8_t os;                // Operating system on this output
    uint8_t chain_direction;  // dh_direction_t in which screen index increases
    uint8_t border_direction; // dh_direction_t toward the other computer
    uint8_t mouse_park_pos;    // Where the mouse goes after switch
    uint8_t swap_ctrl_gui;     // Emit physical Ctrl as GUI and GUI as Ctrl
    /* Windows' pointer speed, 1–20, and one monitor size per screen in pixels:
       the board copies Windows' maths with them on monitors it cannot place
       (#312). 0 is not set. */
    uint8_t pointer_speed;
    dh_seam_range_t seam_ranges[DH_SEAM_RANGE_CAPACITY]; // Corresponding seam segments
    dh_keymap_profile_t keymap; // Physical-key transform for this output
    dh_monitor_size_t monitor_size[DH_MONITOR_SIZE_CAPACITY]; // Per-screen pixels, 0 = main's
    int16_t monitor_offset[DH_MONITOR_SIZE_CAPACITY]; // Per-screen pixels across the chain, 0 = level
    screensaver_t screensaver; // Screensaver parameters for this output
} output_t;
