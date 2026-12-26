/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include "main.h"

test_cursor_trace_event_t test_cursor_trace_events[TEST_CURSOR_TRACE_CAPACITY];
int test_cursor_trace_event_count;

void cursor_trace_test_clear(void) {
    test_cursor_trace_event_count = 0;
}

void cursor_trace_event(const device_t *state, dh_cursor_trace_event_t event,
                        uint8_t query_id, int16_t move_x, int16_t move_y,
                        uint8_t direction, uint8_t transition) {
    (void)state;
    if (test_cursor_trace_event_count < TEST_CURSOR_TRACE_CAPACITY)
        test_cursor_trace_events[test_cursor_trace_event_count] =
            (test_cursor_trace_event_t){
                .event = event,
                .query_id = query_id,
                .move_x = move_x,
                .move_y = move_y,
                .direction = direction,
                .transition = transition,
            };
    test_cursor_trace_event_count++;
}

void sleep_sync_trace(const device_t *state, dh_sleep_sync_trace_t what, int16_t value,
                      uint64_t now_us) {
    (void)state;
    (void)what;
    (void)value;
    (void)now_us;
}
