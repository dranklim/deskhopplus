/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include "main.h"

unsigned trace_event_count;
dh_cursor_trace_event_t trace_last_event;
uint8_t trace_last_query_id;
int16_t trace_last_move_x;
int16_t trace_last_move_y;
uint8_t trace_last_direction;
uint8_t trace_last_transition;

void cursor_trace_event(const device_t *state, dh_cursor_trace_event_t event,
                        uint8_t query_id, int16_t move_x, int16_t move_y,
                        uint8_t direction, uint8_t transition) {
    (void)state;
    trace_event_count++;
    trace_last_event = event;
    trace_last_query_id = query_id;
    trace_last_move_x = move_x;
    trace_last_move_y = move_y;
    trace_last_direction = direction;
    trace_last_transition = transition;
}

void sleep_sync_trace(const device_t *state, dh_sleep_sync_trace_t what, int16_t value,
                      uint64_t now_us) {
    (void)state;
    (void)what;
    (void)value;
    (void)now_us;
}
