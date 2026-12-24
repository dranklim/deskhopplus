/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include "dh_screen_geometry.h"

#include "dh_windows_pointer.h"

#define SCREEN_UNITS (MAX_SCREEN_COORD + 1)

/* A screen number to its index in the per-screen arrays: a number past the
   last screen, or none at all, is the main screen. */
static uint32_t screen_index_of(uint32_t screen) {
    return screen >= 1 && screen <= DH_MONITOR_SIZE_CAPACITY ? screen - 1 : 0;
}

/* The screen's size, or the main screen's when it has none of its own. */
static uint16_t screen_size_of(const output_t *output, uint32_t index, bool vertical) {
    const dh_monitor_size_t *size = &output->monitor_size[index];
    if (!size->width || !size->height)
        size = &output->monitor_size[0];
    return vertical ? size->height : size->width;
}

int32_t dh_screen_pixels(const output_t *output, bool vertical, uint32_t screen) {
    if (output->os != WINDOWS || !dh_windows_pointer_speed_is_set(output->pointer_speed))
        return 0;
    return screen_size_of(output, screen_index_of(screen), vertical);
}

int32_t dh_screen_chain_keep(const output_t *output, uint32_t from_screen, uint32_t to_screen,
                             bool chain_vertical, int32_t units) {
    const uint32_t from = screen_index_of(from_screen);
    const uint32_t to = screen_index_of(to_screen);
    if (from == to)
        return units;

    /* Across the chain: the axis the screens are not laid out along. */
    const bool across = !chain_vertical;
    const uint16_t from_px = screen_size_of(output, from, across);
    const uint16_t to_px = screen_size_of(output, to, across);
    if (!from_px || !to_px)
        return units;
    const int16_t from_offset = output->monitor_offset[from];
    const int16_t to_offset = output->monitor_offset[to];
    /* Same size, hung level: nothing to work out, and no pixel rounding to
       lose on a desk that has been crossing like this all along. */
    if (from_px == to_px && from_offset == to_offset)
        return units;

    /* The pixel across the chain the coordinate is in, measured from the main
       screen's edge, then the same distance from the new screen's edge. */
    const int64_t global = from_offset + (int64_t)units * from_px / SCREEN_UNITS;
    int64_t local = global - to_offset;
    if (local < 0)
        local = 0;
    if (local > (int64_t)to_px - 1)
        local = (int64_t)to_px - 1;
    /* The first board unit of that pixel, as the Windows estimate does. */
    const int64_t kept = (local * SCREEN_UNITS + to_px - 1) / to_px;
    return (int32_t)(kept > MAX_SCREEN_COORD ? MAX_SCREEN_COORD : kept);
}

bool dh_screen_chain_shares_row(const output_t *output, uint32_t from_screen,
                                uint32_t to_screen, bool chain_vertical, int32_t units) {
    const uint32_t from = screen_index_of(from_screen);
    const uint32_t to = screen_index_of(to_screen);
    if (from == to)
        return true;
    /* Only sizes the configuration holds for both screens prove anything:
       a screen left at 0 falls back to the main screen's size, and the
       default offset is also 0, so it cannot say whether the screens are
       level or hung above/below one another. */
    const dh_monitor_size_t *from_size = &output->monitor_size[from];
    const dh_monitor_size_t *to_size = &output->monitor_size[to];
    if (!from_size->width || !from_size->height || !to_size->width || !to_size->height)
        return true;
    const bool across = !chain_vertical;
    const uint16_t from_px = across ? from_size->height : from_size->width;
    const uint16_t to_px = across ? to_size->height : to_size->width;
    const int64_t global = (int64_t)output->monitor_offset[from] +
                           (int64_t)units * from_px / SCREEN_UNITS;
    const int64_t local = global - output->monitor_offset[to];
    return local >= 0 && local < to_px;
}

int32_t dh_screen_slip_keep(const output_t *output, uint32_t from_screen, uint32_t to_screen,
                            bool chain_vertical, int32_t units, uint8_t mode) {
    const uint32_t from = screen_index_of(from_screen);
    const uint32_t to = screen_index_of(to_screen);
    if (from == to)
        return units;
    const int32_t kept = dh_screen_chain_keep(output, from_screen, to_screen, chain_vertical,
                                              units);
    const bool across = !chain_vertical;
    const uint16_t from_px = screen_size_of(output, from, across);
    const uint16_t to_px = screen_size_of(output, to, across);
    if (from_px < 2 || to_px < 2 || mode == DH_SLIP_MODE_LEVEL)
        return kept;
    if (mode == DH_SLIP_MODE_SCALE) {
        /* The whole edge of one screen onto the whole edge of the other. */
        const int64_t row = (int64_t)units * (to_px - 1) / MAX_SCREEN_COORD;
        const int64_t result = (row * SCREEN_UNITS + to_px - 1) / to_px;
        return (int32_t)(result > MAX_SCREEN_COORD ? MAX_SCREEN_COORD : result);
    }
    const int32_t from_top = output->monitor_offset[from];
    const int32_t to_top = output->monitor_offset[to];
    /* Rows in common: the OS's own row is the one to keep. */
    if (from_top + from_px > to_top && to_top + to_px > from_top)
        return kept;

    /* Hung wholly above or below: measure from the edge where they come
       closest, and spread the distance over the screen that took the cursor. */
    const int64_t local = (int64_t)units * from_px / SCREEN_UNITS;
    const bool from_above = from_top + from_px <= to_top;
    /* Distance from the edge of `from` that faces `to`: a screen hanging above
       faces down with its bottom, one hanging below faces up with its top. */
    const int64_t apart = (from_above ? (int64_t)from_px - 1 - local : local) * (to_px - 1) /
                          (from_px - 1);
    const int64_t row = from_above ? apart : (int64_t)to_px - 1 - apart;
    const int64_t result = (row * SCREEN_UNITS + to_px - 1) / to_px;
    return (int32_t)(result > MAX_SCREEN_COORD ? MAX_SCREEN_COORD : result);
}

bool dh_seam_pixels_keep(const output_t *from, uint32_t from_screen, const output_t *to,
                         uint32_t to_screen, bool along_y, int32_t units, int32_t *kept) {
    const uint16_t from_px = screen_size_of(from, screen_index_of(from_screen), along_y);
    const uint16_t to_px = screen_size_of(to, screen_index_of(to_screen), along_y);
    if (!from_px || !to_px)
        return false;

    /* The pixel the coordinate is in, then the first board unit of that
       pixel on the screen it lands on — the same rounding the chain keeps. */
    const int64_t pixels = (int64_t)units * from_px / SCREEN_UNITS;
    int64_t local = pixels;
    if (local > (int64_t)to_px - 1)
        local = (int64_t)to_px - 1;
    const int64_t result = (local * SCREEN_UNITS + to_px - 1) / to_px;
    *kept = (int32_t)(result > MAX_SCREEN_COORD ? MAX_SCREEN_COORD : result);
    return true;
}
