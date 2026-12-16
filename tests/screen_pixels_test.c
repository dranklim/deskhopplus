/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * One monitor size per screen (config version 16): which pixel size the
 * board's copy of Windows' pointer maths uses for a screen, and what it
 * falls back to.
 */

#include <stdio.h>
#include <string.h>

#include "dh_screen_pixels.h"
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

    if (failures) {
        fprintf(stderr, "%d screen pixel check(s) failed\n", failures);
        return 1;
    }
    puts("screen_pixels_test: ok");
    return 0;
}
