/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include "dh_screen_pixels.h"

#include "dh_windows_pointer.h"

int32_t dh_screen_pixels(const output_t *output, bool vertical, uint32_t screen) {
    if (output->os != WINDOWS || !dh_windows_pointer_speed_is_set(output->pointer_speed))
        return 0;

    /* Screens 1-7 have a size of their own; anything else is the main one. */
    const uint32_t index = screen >= 1 && screen <= DH_MONITOR_SIZE_CAPACITY ? screen - 1 : 0;
    const dh_monitor_size_t *size = &output->monitor_size[index];
    /* Half a size is no size: the screen falls back to what the main screen
       saved, as an unset screen does. */
    if (!size->width || !size->height)
        size = &output->monitor_size[0];
    if (!size->width || !size->height)
        return 0;

    return vertical ? size->height : size->width;
}
