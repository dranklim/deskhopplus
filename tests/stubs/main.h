/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once

#include <stdbool.h>
#include <stdint.h>

#include "dh_mouse_layout.h"
#include "dh_cursor_trace.h"
#include "screen.h"

#define NUM_SCREENS 2
#define MIN_SCREEN_COORD 0
#define MAX_SCREEN_COORD 32767
#define MOUSE_ZOOM_SCALING_FACTOR 2

enum screen_pos_e {
    NONE = DH_DIRECTION_NONE,
    LEFT = DH_DIRECTION_LEFT,
    RIGHT = DH_DIRECTION_RIGHT,
    TOP = DH_DIRECTION_TOP,
    BOTTOM = DH_DIRECTION_BOTTOM,
};

typedef struct {
    int32_t move_x;
    int32_t move_y;
    int32_t wheel;
    int32_t pan;
    int32_t buttons;
} mouse_values_t;

typedef enum {
    CURSOR_CROSSING_IDLE = 0,
    CURSOR_CROSSING_WAITING,
    CURSOR_CROSSING_REANCHORED,
    CURSOR_CROSSING_FALLBACK,
    CURSOR_CROSSING_CANCELLED,
} cursor_crossing_phase_t;

typedef enum {
    CURSOR_CROSSING_SOURCE_REANCHOR = 0,
    CURSOR_CROSSING_CHAIN_REANCHOR,
    CURSOR_CROSSING_MACOS_PLACEMENT,
    CURSOR_CROSSING_CHAIN_PLACEMENT,
    CURSOR_CROSSING_SCREEN_SYNC,
} cursor_crossing_kind_t;

typedef struct {
    cursor_crossing_phase_t phase;
    cursor_crossing_kind_t kind;
    uint8_t direction;
    uint8_t output;
    uint8_t query_id;
    uint8_t target_screen;
    uint16_t target_position;
    bool query_sent;
    bool queried_edge_left;
    uint32_t started_us;
} cursor_crossing_t;

typedef struct {
    uint8_t output;
    uint8_t direction;
    uint8_t screen;
} cursor_screen_sync_confirmation_t;

typedef struct {
    bool outstanding;
    bool refusal_pending;
    uint8_t screen;
    uint8_t travel;
    uint8_t reason;
    bool q0_readback;
    uint8_t readbacks_to_ignore;
} cursor_placement_pending_t;

typedef struct {
    struct {
        uint16_t jump_threshold;
        uint8_t enable_acceleration;
        /* The seam switch (#29): 1 keeps the same distance down the screen
           across the seam in pixels. */
        uint8_t seam_pixel_aligned;
        /* Which height a slip keeps between this computer's own screens. */
        uint8_t seam_slip_mode;
        output_t output[NUM_SCREENS];
    } config;
    uint8_t active_output;
    int16_t pointer_x;
    int16_t pointer_y;
    int16_t mouse_buttons;
    bool mouse_zoom;
    bool switch_lock;
    bool gaming_mode;
    bool boot_mouse_mode[NUM_SCREENS];
    bool relative_mouse;
    int8_t windows_part_pixel[NUM_SCREENS][2];
    cursor_crossing_t cursor_crossing;
    cursor_screen_sync_confirmation_t screen_sync_confirmation;
    volatile bool mouse_report_active;
    uint8_t output_arrival_guard;
    uint8_t output_arrival_screen;
    uint16_t output_arrival_reverse;
    uint8_t next_cursor_query_id;
    uint8_t chain_place_pending;
    cursor_placement_pending_t cursor_placement_pending[NUM_SCREENS];
} device_t;

typedef enum {
    CURSOR_QUERY_UNAVAILABLE = 0,
    CURSOR_QUERY_RETRY,
    CURSOR_QUERY_SENT,
} cursor_query_result_t;

typedef struct {
    uint8_t type;
    union { uint8_t data[8]; uint16_t data16[4]; };
    uint8_t checksum;
} uart_packet_t;

typedef struct {
    dh_cursor_trace_event_t event;
    uint8_t query_id;
    int16_t move_x;
    int16_t move_y;
    uint8_t direction;
    uint8_t transition;
} test_cursor_trace_event_t;

#define TEST_CURSOR_TRACE_CAPACITY 32
extern test_cursor_trace_event_t test_cursor_trace_events[TEST_CURSOR_TRACE_CAPACITY];
extern int test_cursor_trace_event_count;
void cursor_trace_test_clear(void);

#define OUTPUT_A 0
#define OUTPUT_B 1
static inline uint32_t time_us_32(void) { return 0; }
static inline void sleep_us(uint32_t us) { (void)us; }
typedef int critical_section_t;
static inline void critical_section_init(critical_section_t *lock) { (void)lock; }
static inline void critical_section_enter_blocking(critical_section_t *lock) { (void)lock; }
static inline void critical_section_exit(critical_section_t *lock) { (void)lock; }

extern device_t global_state;

void channel_place_cursor(uint8_t, uint8_t, uint8_t, uint8_t, uint16_t);
cursor_query_result_t channel_query_cursor(uint8_t, uint8_t);
bool channel_place_cursor_correlated(uint8_t, uint8_t, uint8_t, uint8_t, uint16_t, uint8_t);
bool channel_output_helper_present(uint8_t);
void mouse_crossing_task(device_t *, uint32_t);
void cursor_output_switched(device_t *);
void mouse_crossing_query_unavailable(device_t *, uint8_t, uint8_t);
bool apply_helper_cursor_position(device_t *, uint8_t, uint8_t, int16_t, int16_t, uint8_t);
void cursor_placement_forget_readbacks(device_t *);
void cursor_crossing_init(void);
void cursor_crossing_enter(void);
void cursor_crossing_exit(void);
void cursor_placement_refused(device_t *, uint8_t output, uint8_t reason);
void handle_cursor_position_msg(uart_packet_t *, device_t *);
void handle_cursor_refused_msg(uart_packet_t *, device_t *);
void cursor_trace_event(const device_t *, dh_cursor_trace_event_t, uint8_t,
                        int16_t, int16_t, uint8_t, uint8_t);

#define ABSOLUTE 0
#define RELATIVE 1
#define BOOT_RELATIVE 3
typedef struct {
    uint8_t buttons;
    int16_t x, y;
    int8_t wheel, pan;
    uint8_t mode;
} mouse_report_t;
void output_mouse_report(mouse_report_t *, device_t *);
mouse_report_t create_mouse_report(device_t *, mouse_values_t *);
void set_active_output(device_t *, uint8_t);
