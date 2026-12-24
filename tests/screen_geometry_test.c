/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * One geometry per screen: which pixel size the board's copy of Windows'
 * pointer maths uses for a screen (config version 16), and where a point on
 * one screen of a chain lands on the next (config version 17, #313).
 */

#include <stdio.h>
#include <string.h>

#include "dh_screen_geometry.h"
#include "dh_windows_pointer.h"

static int failures;

static void check(bool ok, const char *what) {
    if (!ok) {
        failures++;
        fprintf(stderr, "FAIL: %s\n", what);
    }
}

static void set_size(output_t *output, uint32_t screen, uint16_t width, uint16_t height) {
    output->monitor_size[screen - 1].width = width;
    output->monitor_size[screen - 1].height = height;
}

int main(void) {
    output_t output = {0};
    output.os = WINDOWS;
    output.pointer_speed = 10;

    /* Nothing saved: the board keeps its own estimate. */
    check(dh_screen_pixels(&output, false, 1) == 0, "no size saved, no pixels");
    check(dh_screen_pixels(&output, true, 3) == 0, "no size saved, no pixels on screen 3");

    /* Only the main screen saved: every screen uses its size. */
    set_size(&output, 1, 1920, 1080);
    check(dh_screen_pixels(&output, false, 1) == 1920, "main screen width");
    check(dh_screen_pixels(&output, true, 1) == 1080, "main screen height");
    check(dh_screen_pixels(&output, false, 2) == 1920, "screen 2 falls back to the main screen");
    check(dh_screen_pixels(&output, true, 4) == 1080, "screen 4 falls back to the main screen");

    /* One screen of its own: that screen uses it, the rest still fall back. */
    set_size(&output, 3, 2560, 1440);
    check(dh_screen_pixels(&output, false, 3) == 2560, "screen 3 width");
    check(dh_screen_pixels(&output, true, 3) == 1440, "screen 3 height");
    check(dh_screen_pixels(&output, false, 2) == 1920, "screen 2 keeps the main screen's width");
    check(dh_screen_pixels(&output, false, 4) == 1920, "screen 4 keeps the main screen's width");

    /* Half a size is no size (#312): the screen uses the main screen's. */
    set_size(&output, 2, 3840, 0);
    check(dh_screen_pixels(&output, false, 2) == 1920, "width alone falls back to the main screen");
    set_size(&output, 2, 0, 2160);
    check(dh_screen_pixels(&output, true, 2) == 1080, "height alone falls back to the main screen");

    /* A screen number past the last one with a size uses the main screen's. */
    check(dh_screen_pixels(&output, false, 9) == 1920, "screen 9 falls back to the main screen");
    check(dh_screen_pixels(&output, false, 0) == 1920, "screen 0 falls back to the main screen");

    /* The last screen with a size of its own (7) is reachable. */
    set_size(&output, DH_MONITOR_SIZE_CAPACITY, 1280, 720);
    check(dh_screen_pixels(&output, false, DH_MONITOR_SIZE_CAPACITY) == 1280, "screen 7 width");
    check(dh_screen_pixels(&output, true, DH_MONITOR_SIZE_CAPACITY) == 720, "screen 7 height");

    /* Two outputs keep their own sizes. */
    output_t other = output;
    other.monitor_size[2].width = 3440;
    other.monitor_size[2].height = 1440;
    check(dh_screen_pixels(&output, false, 3) == 2560, "output A keeps its screen 3 width");
    check(dh_screen_pixels(&other, false, 3) == 3440, "output B has its own screen 3 width");

    /* No pointer speed saved, or not Windows: the board keeps its own estimate. */
    output_t mac = output;
    mac.os = MACOS;
    check(dh_screen_pixels(&mac, false, 3) == 0, "a macOS output uses no pixel size");
    output_t unsaved = output;
    unsaved.pointer_speed = 0;
    check(dh_screen_pixels(&unsaved, false, 3) == 0, "no pointer speed, no pixel size");

    /* ---- where a point lands on the next screen of the chain (#313) ---- */
    output_t chain = {0};
    chain.os = WINDOWS;
    chain.pointer_speed = 10;
    chain.monitor_offset[0] = 0;
    chain.monitor_offset[1] = 0;

    /* Same size, level: the coordinate carries over untouched, as it always
       did — no pixel rounding on a desk that has been crossing like this. */
    chain.monitor_size[0] = (dh_monitor_size_t){1920, 1080};
    chain.monitor_size[1] = (dh_monitor_size_t){1920, 1080};
    check(dh_screen_chain_keep(&chain, 1, 2, false, 16000) == 16000,
          "same size and level: the coordinate carries over");
    check(dh_screen_chain_keep(&chain, 1, 2, false, 0) == 0, "level screens keep the top");
    check(dh_screen_chain_keep(&chain, 1, 2, false, MAX_SCREEN_COORD) == MAX_SCREEN_COORD,
          "level screens keep the bottom");

    /* Screen 2 with no size of its own uses the main screen's: still level and
       the same size, so nothing moves. */
    chain.monitor_size[1] = (dh_monitor_size_t){0, 0};
    check(dh_screen_chain_keep(&chain, 1, 2, false, 16000) == 16000,
          "a screen with no size uses the main screen's, and carries over");

    /* A taller screen 2, hung level with the main one: half way up the 1080
       screen is 540 pixels down, which is 0.375 of the 1440 one. */
    chain.monitor_size[0] = (dh_monitor_size_t){1920, 1080};
    chain.monitor_size[1] = (dh_monitor_size_t){2560, 1440};
    check(dh_screen_chain_keep(&chain, 1, 2, false, 16384) == 12288,
          "half way up a 1080 screen is 540 of a 1440 screen's 1440 pixels");
    check(dh_screen_chain_keep(&chain, 1, 2, false, 0) == 0, "the tops still line up");
    /* And coming back: 540 of the 1440 screen is the middle of the 1080 one. */
    check(dh_screen_chain_keep(&chain, 2, 1, false, 12288) == 16384,
          "the way back lands on the same pixel");

    /* Screen 2 hung 360 pixels lower (a 1440 screen centred on a 2160 one):
       the same pixel is 540 - 360 = 180 down the 1440 screen. */
    chain.monitor_size[0] = (dh_monitor_size_t){3840, 2160};
    chain.monitor_size[1] = (dh_monitor_size_t){2560, 1440};
    chain.monitor_offset[1] = 360;
    check(dh_screen_chain_keep(&chain, 1, 2, false, 8192) == 4096,
          "540 down a 2160 screen is 180 down a 1440 screen hung 360 lower");
    /* A screen hung 2000 pixels lower: a point 540 down the main screen is
       above its top, so it is clamped there. */
    chain.monitor_size[0] = (dh_monitor_size_t){1920, 1080};
    chain.monitor_size[1] = (dh_monitor_size_t){1920, 1080};
    chain.monitor_offset[1] = 2000;
    check(dh_screen_chain_keep(&chain, 1, 2, false, 16384) == 0,
          "a point above the next screen clamps to its top");
    /* Hung 200 pixels higher instead: the same point is 740 down it. */
    chain.monitor_offset[1] = -200;
    check(dh_screen_chain_keep(&chain, 1, 2, false, 16384) == 22453,
          "a screen hung higher puts the point further down it");

    /* The bottom of a taller screen clamps to the bottom of a shorter one
       instead of running past it. */
    chain.monitor_offset[1] = 0;
    chain.monitor_size[0] = (dh_monitor_size_t){1920, 1440};
    chain.monitor_size[1] = (dh_monitor_size_t){1920, 1080};
    check(dh_screen_chain_keep(&chain, 1, 2, false, MAX_SCREEN_COORD) == 32738,
          "the bottom clamps to the last pixel of the shorter screen");
    check(dh_screen_chain_keep(&chain, 1, 2, false, 30000) == 32738,
          "30000 of a 1440 screen is its pixel 1318, past the 1080 screen's last");

    /* A top/bottom chain carries x, so the widths are what line up. */
    chain.monitor_size[0] = (dh_monitor_size_t){1920, 1080};
    chain.monitor_size[1] = (dh_monitor_size_t){1280, 1080};
    chain.monitor_offset[1] = 0;
    check(dh_screen_chain_keep(&chain, 1, 2, true, 16384) == 24576,
          "half way across a 1920 screen is 960 of a 1280 screen's 1280 pixels");
    check(dh_screen_chain_keep(&chain, 1, 2, true, 16000) == 23988,
          "937 pixels across a 1920 screen is 937 of a 1280 screen");

    /* ---- a cursor that slips onto another screen of the same computer ---- */
    /* The desk that asked for it: 2048x1152 main screen, a 1920x1198 second
       monitor hung above it with a 197-pixel gap, so not one row is shared. */
    output_t desk = {0};
    desk.os = WINDOWS;
    desk.pointer_speed = 10;
    desk.monitor_size[0] = (dh_monitor_size_t){2048, 1152};
    desk.monitor_size[1] = (dh_monitor_size_t){1920, 1198};
    desk.monitor_offset[1] = -1395;
    /* Its top row is the main screen's top row: the two edges that face each
       other are the second monitor's bottom and the main screen's top. */
    check(dh_screen_slip_keep(&desk, 2, 1, false, MAX_SCREEN_COORD, DH_SLIP_MODE_MIRROR) == 0,
          "the bottom of the screen above lands on the top of the screen below");
    /* The middle of the screen above is the middle of the one below. */
    check(dh_screen_slip_keep(&desk, 2, 1, false, 16384, DH_SLIP_MODE_MIRROR) == 16356,
          "the middle of a 1198-high screen is 576 down a 1152-high one");
    check(dh_screen_slip_keep(&desk, 2, 1, false, 0, DH_SLIP_MODE_MIRROR) == 32740,
          "the top of the screen above lands on the bottom of the one below");
    /* And the other way round: the main screen's top is the second monitor's
       bottom, its bottom the second monitor's top. */
    check(dh_screen_slip_keep(&desk, 1, 2, false, 0, DH_SLIP_MODE_MIRROR) == 32741,
          "the top of the screen below lands on the bottom of the one above");
    check(dh_screen_slip_keep(&desk, 1, 2, false, 16384, DH_SLIP_MODE_MIRROR) == 16357,
          "the middle of the main screen is the middle of the screen above");
    check(dh_screen_slip_keep(&desk, 1, 2, false, MAX_SCREEN_COORD, DH_SLIP_MODE_MIRROR) == 0,
          "the bottom of the screen below lands on the top of the one above");

    /* Rows in common: the OS's own row is kept, as the chain already does. */
    desk.monitor_offset[1] = -200;
    for (int units = 0; units <= MAX_SCREEN_COORD; units += 4093)
        check(dh_screen_slip_keep(&desk, 2, 1, false, units, DH_SLIP_MODE_MIRROR) ==
                  dh_screen_chain_keep(&desk, 2, 1, false, units),
              "screens that share rows keep the OS's row");

    /* The two other settings the page offers. Back to the desk that shares no
       row: the row the OS kept clamps every point to one line of the screen
       below, and the whole edge scaled keeps the top of the screen above on the
       top of the one below (the mirror puts it on the bottom). */
    desk.monitor_offset[1] = -1395;
    for (int units = 0; units <= MAX_SCREEN_COORD; units += 4093)
        check(dh_screen_slip_keep(&desk, 2, 1, false, units, DH_SLIP_MODE_LEVEL) ==
                  dh_screen_chain_keep(&desk, 2, 1, false, units),
              "the level setting is the row the OS kept");
    check(dh_screen_slip_keep(&desk, 2, 1, false, 0, DH_SLIP_MODE_LEVEL) == 0 &&
              dh_screen_slip_keep(&desk, 2, 1, false, 16384, DH_SLIP_MODE_LEVEL) == 0,
          "with no row in common the level setting puts every height on one line");
    check(dh_screen_slip_keep(&desk, 2, 1, false, 0, DH_SLIP_MODE_SCALE) == 0 &&
              dh_screen_slip_keep(&desk, 2, 1, false, 16384, DH_SLIP_MODE_SCALE) == 16356 &&
              dh_screen_slip_keep(&desk, 2, 1, false, MAX_SCREEN_COORD, DH_SLIP_MODE_SCALE) ==
                  32740,
          "the scaled setting carries the whole edge onto the whole edge the same way up");
    check(dh_screen_slip_keep(&desk, 1, 2, false, 0, DH_SLIP_MODE_SCALE) == 0 &&
              dh_screen_slip_keep(&desk, 1, 2, false, MAX_SCREEN_COORD, DH_SLIP_MODE_SCALE) ==
                  32741,
          "and the same the other way round");

    /* No sizes at all: no geometry to work with, so nothing moves. */
    output_t bare = {0};
    check(dh_screen_chain_keep(&bare, 1, 2, false, 16000) == 16000,
          "no sizes saved: the coordinate carries over");

    /* A screen number off the end has no geometry of its own; it is the main
       screen, so the coordinate is only scaled by what it does have. */
    chain.monitor_size[0] = (dh_monitor_size_t){1920, 1080};
    chain.monitor_size[1] = (dh_monitor_size_t){1920, 1080};
    chain.monitor_offset[1] = 0;
    check(dh_screen_chain_keep(&chain, 1, 1, false, 16000) == 16000,
          "the same screen keeps its coordinate");


    /* ---- can relative motion on Windows cross the chain here? ---- */

    /* The reported desk: B's screen 2 hangs wholly above its main screen, so
       no row of one has pixels on the other; a relative report stops at the
       edge and the helper has to place the cursor. */
    output_t desk_b = {0};
    desk_b.monitor_size[0] = (dh_monitor_size_t){2048, 1152};
    desk_b.monitor_size[1] = (dh_monitor_size_t){1920, 1200};
    desk_b.monitor_offset[1] = -1396;
    check(!dh_screen_chain_shares_row(&desk_b, 1, 2, false, 0),
          "a screen wholly above shares no row at its top");
    check(!dh_screen_chain_shares_row(&desk_b, 1, 2, false, 16384),
          "a screen wholly above shares no row in its middle");
    check(!dh_screen_chain_shares_row(&desk_b, 1, 2, false, MAX_SCREEN_COORD),
          "a screen wholly above shares no row at its bottom");
    check(!dh_screen_chain_shares_row(&desk_b, 2, 1, false, 16384),
          "and the same coming back down");

    /* Screens of different sizes hung offset: only rows that are on the target
       screen cross by relative motion. */
    output_t offset_chain = {0};
    offset_chain.monitor_size[0] = (dh_monitor_size_t){3840, 2160};
    offset_chain.monitor_size[1] = (dh_monitor_size_t){2560, 1440};
    offset_chain.monitor_offset[1] = 360;
    check(!dh_screen_chain_shares_row(&offset_chain, 1, 2, false, 1024),
          "a row above the lower screen cannot cross to it");
    check(dh_screen_chain_shares_row(&offset_chain, 1, 2, false, 8192),
          "a row 540 down the main screen is 180 down the lower screen");
    check(!dh_screen_chain_shares_row(&offset_chain, 1, 2, false, 28672),
          "a row below the lower screen cannot cross to it");
    check(dh_screen_chain_shares_row(&offset_chain, 2, 1, false, 8192),
          "and the lower screen's middle row is on the main screen");

    /* A top/bottom chain carries x across it, and the widths and offsets are
       what decide whether the columns overlap. */
    output_t wide_chain = {0};
    wide_chain.monitor_size[0] = (dh_monitor_size_t){1920, 1080};
    wide_chain.monitor_size[1] = (dh_monitor_size_t){1280, 1080};
    wide_chain.monitor_offset[1] = 200;
    check(!dh_screen_chain_shares_row(&wide_chain, 1, 2, true, 1024),
          "a column left of the narrower screen cannot cross to it");
    check(dh_screen_chain_shares_row(&wide_chain, 1, 2, true, 8192),
          "a column 480 across the main screen is 280 across the narrower one");
    check(!dh_screen_chain_shares_row(&wide_chain, 1, 2, true, 30000),
          "a column right of the narrower screen cannot cross to it");

    /* No sizes saved: keep the old behaviour rather than place blindly. */
    output_t unknown_sizes = {0};
    check(dh_screen_chain_shares_row(&unknown_sizes, 1, 2, false, 0) &&
              dh_screen_chain_shares_row(&unknown_sizes, 1, 2, false, MAX_SCREEN_COORD),
          "geometry unknown leaves the relative crossing as it was");

    /* A main size alone does not prove the second screen level: its size and
       offset sat at their defaults in every configuration written before the
       per-screen fields existed. */
    output_t implicit_second = {0};
    implicit_second.monitor_size[0] = (dh_monitor_size_t){2048, 1152};
    check(dh_screen_chain_shares_row(&implicit_second, 1, 2, false, 16384),
          "a second screen without a size of its own is still unknown");

    /* ---- across the seam between the two computers (#29) ---- */

    output_t left = {0}, right = {0};
    left.monitor_size[0] = (dh_monitor_size_t){1920, 1080};
    right.monitor_size[0] = (dh_monitor_size_t){1920, 1440};
    int32_t kept = -1;

    /* 270 pixels down a 1080-high screen is 270 pixels down a 1440-high one:
       8192 of the first is 6144 of the second, not 8192. */
    check(dh_seam_pixels_keep(&left, 1, &right, 1, true, 8192, &kept) && kept == 6144,
          "a quarter down a 1080 screen is a quarter of 1440's 270 pixels");
    check(dh_seam_pixels_keep(&right, 1, &left, 1, true, 6144, &kept) && kept == 8192,
          "and back again: 270 pixels down 1440 is 270 down 1080");
    /* Half way is 540 pixels, which is 540 of 1440, so 12288. */
    check(dh_seam_pixels_keep(&left, 1, &right, 1, true, 16384, &kept) && kept == 12288,
          "half way down a 1080 screen is 540 of a 1440 screen's pixels");
    /* Below the shorter screen's bottom: clamped to the last pixel of the
       taller one. 1080-1 pixels down 1080 is 1079 of 1440. */
    check(dh_seam_pixels_keep(&right, 1, &left, 1, true, 32767, &kept) && kept == 32738,
          "the bottom of the taller screen is the bottom of the shorter one");

    /* A top/bottom seam carries x, so the widths are what line up. */
    output_t above = {0}, below = {0};
    above.monitor_size[0] = (dh_monitor_size_t){1920, 1080};
    below.monitor_size[0] = (dh_monitor_size_t){1280, 1080};
    check(dh_seam_pixels_keep(&above, 1, &below, 1, false, 16384, &kept) && kept == 24576,
          "half way across a 1920 screen is 960 of a 1280 screen's pixels");

    /* Nothing saved on either side: no geometry to work with, the ranges stay. */
    output_t unsized = {0};
    check(!dh_seam_pixels_keep(&unsized, 1, &right, 1, true, 8192, &kept),
          "no sizes saved: the board keeps the mapping it had");
    check(!dh_seam_pixels_keep(&left, 1, &unsized, 1, true, 8192, &kept),
          "no size on the screen it lands on either");

    /* The size of the screen the cursor is on, not just the main one. */
    left.monitor_size[1] = (dh_monitor_size_t){1920, 2160};
    check(dh_seam_pixels_keep(&left, 2, &right, 1, true, 8192, &kept) && kept == 12288,
          "a taller screen on the way out: 540 down a 2160 screen is 540 down a 1440 one");

    if (failures) {
        fprintf(stderr, "%d screen geometry check(s) failed\n", failures);
        return 1;
    }
    puts("screen_geometry_test: ok");
    return 0;
}
