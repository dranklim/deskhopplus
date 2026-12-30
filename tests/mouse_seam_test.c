/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include <stdio.h>
#include <string.h>

#include "dh_place.h"
#include "main.h"

device_t global_state;
static int output_switches;
static int placements;
static uint8_t placed_output;
static uint8_t placed_screen;
static uint8_t placed_chain;
static uint8_t placed_border;
static uint16_t placed_position;
static int source_queries;
static bool source_query_available;
static int source_query_retries;
static uint8_t source_query_id;
static bool placement_query_available;
static uint8_t placement_query_id;

static mouse_report_t emitted_reports[32];
static uint8_t emitted_outputs[32];
static int emitted_count;

void output_mouse_report(mouse_report_t *report, device_t *state) {
    if (emitted_count < 32) {
        emitted_reports[emitted_count] = *report;
        emitted_outputs[emitted_count] = state->active_output;
    }
    emitted_count++;
}

enum screen_pos_e update_mouse_position(device_t *, mouse_values_t *);
enum screen_pos_e process_mouse_position(device_t *, mouse_values_t *);
void do_screen_switch(device_t *, int);
void cursor_placement_refused(device_t *, uint8_t, uint8_t);
void cursor_placement_forget_readbacks(device_t *);
static bool emitted_walk(uint8_t output, int from, enum screen_pos_e direction);

void set_active_output(device_t *state, uint8_t output) {
    output_switches++;
    state->active_output = output;
}

void channel_place_cursor(uint8_t output, uint8_t screen, uint8_t chain, uint8_t border,
                          uint16_t position) {
    placements++;
    placed_output = output;
    placed_screen = screen;
    placed_chain = chain;
    placed_border = border;
    placed_position = position;
}

cursor_query_result_t channel_query_cursor(uint8_t output, uint8_t query_id) {
    (void)output;
    source_queries++;
    source_query_id = query_id;
    if (source_query_retries > 0) {
        source_query_retries--;
        return CURSOR_QUERY_RETRY;
    }
    return source_query_available ? CURSOR_QUERY_SENT : CURSOR_QUERY_UNAVAILABLE;
}

bool channel_place_cursor_correlated(uint8_t output, uint8_t screen, uint8_t chain,
                                     uint8_t border, uint16_t position, uint8_t query_id) {
    channel_place_cursor(output, screen, chain, border, position);
    placement_query_id = query_id;
    return placement_query_available;
}

static bool helper_absent[2];

bool channel_output_helper_present(uint8_t output) {
    return !helper_absent[output];
}

/*
 * Before v1.4 there was one seam an output, so a range answered to that
 * output's border direction; the byte the direction lives in was reserved.
 * The migration hands every configured range that one direction, so the tests
 * do the same rather than spelling a direction out at every site.
 */
static void seam_ranges_answer_their_border(device_t *state) {
    for (int output = 0; output < 2; output++) {
        output_t *out = &state->config.output[output];
        for (unsigned int i = 0; i < DH_SEAM_RANGE_CAPACITY; i++) {
            dh_seam_range_t *range = &out->seam_ranges[i];
            if (range->screen_index != 0 && range->start < range->end)
                range->direction = out->border_direction;
        }
    }
}

static int failures;
#define CHECK(condition, message) do { \
    if (!(condition)) { fprintf(stderr, "FAIL mouse_seam: %s\n", message); failures++; } \
} while (0)

/* edge_map.h's original double-and-round formulas, kept independent of firmware math. */
static uint16_t mkroamer_cross(uint16_t position, uint16_t start, uint16_t end) {
    const double fraction = (double)(position - start) / (double)(end - start);
    return (uint16_t)(fraction * 65535.0 + 0.5);
}

static uint16_t mkroamer_entry(uint16_t position, uint16_t start, uint16_t end) {
    return (uint16_t)(start + ((double)position / 65535.0) * (end - start) + 0.5);
}

static device_t side_by_side_state(void) {
    device_t state;
    memset(&state, 0, sizeof state);
    state.pointer_x = 10;
    state.pointer_y = 100;
    state.config.jump_threshold = 5;
    state.config.output[0] = (output_t){
        .number = 0, .screen_count = 2, .screen_index = 1,
        .speed_x = 1, .speed_y = 1,
        .border = {MIN_SCREEN_COORD, MAX_SCREEN_COORD},
        .chain_direction = DH_DIRECTION_RIGHT,
        .border_direction = DH_DIRECTION_LEFT,
    };
    state.config.output[1] = (output_t){
        .number = 1, .screen_count = 3, .screen_index = 1,
        .speed_x = 1, .speed_y = 1,
        .border = {MIN_SCREEN_COORD, MAX_SCREEN_COORD},
        .chain_direction = DH_DIRECTION_LEFT,
        .border_direction = DH_DIRECTION_RIGHT,
    };
    return state;
}

static device_t stacked_computers_state(void) {
    device_t state = side_by_side_state();
    state.pointer_x = 100;
    state.pointer_y = 10;
    state.config.output[0].screen_index = 2;
    state.config.output[0].border_direction = DH_DIRECTION_TOP;
    /* Stacked: the other computer meets this one on its bottom edge. The two
       halves of a seam have to face each other — that mirror is what a seam
       range pair is matched on. */
    state.config.output[1].border_direction = DH_DIRECTION_BOTTOM;
    return state;
}

/* Boot firmware cannot report where its pointer is, so the firmware's guess
   drifts from the host's pointer. The seam stays shut; the hotkey switches. */
static void test_boot_mouse_stops_at_configured_computer_seam(void) {
    device_t state = stacked_computers_state();
    state.pointer_y = MAX_SCREEN_COORD;
    state.config.jump_threshold = 0;
    state.config.output[0].border_direction = DH_DIRECTION_BOTTOM;
    state.boot_mouse_mode[0] = true;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    mouse_values_t values = {.move_y = 10};

    CHECK(update_mouse_position(&state, &values) == NONE,
          "boot mouse crossed the computer seam from a guessed pointer position");
    const mouse_report_t report = create_mouse_report(&state, &values);
    CHECK(report.mode == BOOT_RELATIVE && report.y == 10,
          "boot mouse lost raw motion at the computer seam");
}

static device_t four_screen_corner_state(enum screen_pos_e horizontal,
                                         enum screen_pos_e vertical) {
    device_t state = side_by_side_state();
    state.active_output = 0;
    state.config.output[0].chain_direction = DH_DIRECTION_RIGHT;
    state.config.output[1].chain_direction = DH_DIRECTION_LEFT;
    state.config.output[0].border_direction = (uint8_t)vertical;
    state.config.output[1].border_direction = (uint8_t)dh_opposite_direction(
        (dh_direction_t)vertical);
    state.config.output[0].screen_count = 2;
    state.config.output[1].screen_count = 2;
    const uint8_t source_screen = horizontal == RIGHT ? 1 : 2;
    state.config.output[0].screen_index = source_screen;
    state.config.output[1].screen_index = source_screen == 1 ? 2 : 1;
    state.config.output[0].os = WINDOWS;
    state.config.output[1].os = MACOS;
    state.relative_mouse = source_screen > 1;
    for (uint8_t screen = 1; screen <= 2; screen++) {
        state.config.output[0].seam_ranges[screen - 1] = (dh_seam_range_t){
            .screen_index = screen, .start = 0, .end = DH_SEAM_POSITION_MAX,
        };
        state.config.output[1].seam_ranges[screen - 1] = (dh_seam_range_t){
            .screen_index = screen == 1 ? 2 : 1,
            .start = 0, .end = DH_SEAM_POSITION_MAX,
        };
    }
    return state;
}

typedef struct {
    int16_t x;
    int16_t y;
    int32_t move_x;
    int32_t move_y;
    enum screen_pos_e horizontal;
    enum screen_pos_e vertical;
} corner_case_t;

static const corner_case_t corner_cases[] = {
    {2, 2, -10, -20, LEFT, TOP},
    {MAX_SCREEN_COORD - 2, 2, 10, -20, RIGHT, TOP},
    {2, MAX_SCREEN_COORD - 2, -10, 20, LEFT, BOTTOM},
    {MAX_SCREEN_COORD - 2, MAX_SCREEN_COORD - 2, 10, 20, RIGHT, BOTTOM},
};

static void test_perpendicular_seam_crosses_from_any_monitor(void) {
    device_t state = stacked_computers_state();
    seam_ranges_answer_their_border(&state);
    global_state = state;
    mouse_values_t movement = {.move_y = -16};

    enum screen_pos_e direction = update_mouse_position(&state, &movement);
    CHECK(direction == TOP, "update_mouse_position did not detect the top seam");
    CHECK(state.pointer_y == 10,
          "update_mouse_position discarded the last valid Y before switching");

    output_switches = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, direction);
    CHECK(output_switches == 1 && state.active_output == 1,
          "perpendicular seam did not cross from a non-primary monitor");

    state = stacked_computers_state();
    state.pointer_y = MAX_SCREEN_COORD - 10;
    state.config.output[0].border_direction = DH_DIRECTION_BOTTOM;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    movement.move_y = 16;
    direction = update_mouse_position(&state, &movement);
    CHECK(direction == BOTTOM, "update_mouse_position did not detect the bottom seam");

    output_switches = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, direction);
    CHECK(output_switches == 1 && state.active_output == 1,
          "bottom seam did not cross from a non-primary monitor");
}

static void test_diagonal_push_uses_the_larger_overshoot(void) {
    device_t state = stacked_computers_state();
    state.pointer_x = 2;
    state.pointer_y = 2;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    mouse_values_t movement = {.move_x = -10, .move_y = -20};

    enum screen_pos_e direction = update_mouse_position(&state, &movement);
    CHECK(direction == TOP, "diagonal push did not choose the farther Y overshoot");
    CHECK(state.pointer_x == 2 && state.pointer_y == 2,
          "diagonal push manufactured an exact corner before switching");

    state.pointer_x = 2;
    state.pointer_y = 2;
    movement.move_x = -12;
    movement.move_y = -14;
    CHECK(update_mouse_position(&state, &movement) == TOP,
          "jump threshold distorted the corner overshoot comparison");
}

static void test_non_transition_and_guarded_edges_clamp_normally(void) {
    device_t state = side_by_side_state();
    state.pointer_y = 10;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    mouse_values_t movement = {.move_y = -11};
    CHECK(update_mouse_position(&state, &movement) == NONE,
          "a physical edge with no transition requested a screen switch");
    CHECK(state.pointer_y == MIN_SCREEN_COORD,
          "a physical edge with no transition froze short of the boundary");

    state = stacked_computers_state();
    state.switch_lock = true;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    movement = (mouse_values_t){.move_y = -16};
    CHECK(update_mouse_position(&state, &movement) == NONE,
          "switch lock left a pending geometric crossing");
    CHECK(state.pointer_y == MIN_SCREEN_COORD,
          "switch lock froze the cursor short of the output edge");

    state = stacked_computers_state();
    seam_ranges_answer_their_border(&state);
    global_state = state;
    movement = (mouse_values_t){.move_y = -16, .buttons = 1};
    CHECK(update_mouse_position(&state, &movement) == NONE,
          "held button left a blocked output crossing pending");
    CHECK(state.pointer_y == MIN_SCREEN_COORD,
          "held button froze the cursor short of the output edge");
}

static void test_diagonal_corner_continues_without_a_synthetic_adjacent_seam(void) {
    for (unsigned i = 0; i < sizeof corner_cases / sizeof corner_cases[0]; i++) {
        const corner_case_t *corner = &corner_cases[i];
        const uint8_t source_screen = corner->horizontal == RIGHT ? 1 : 2;
        device_t state = four_screen_corner_state(corner->horizontal, corner->vertical);
        state.pointer_x = corner->x;
        state.pointer_y = corner->y;
        seam_ranges_answer_their_border(&state);
        global_state = state;
        mouse_values_t movement = {
            .move_x = corner->move_x,
            .move_y = corner->move_y,
        };

        CHECK(update_mouse_position(&state, &movement) == corner->vertical,
              "vertical-first corner did not choose the farther overshoot");
        CHECK(state.pointer_x == corner->x && state.pointer_y == corner->y,
              "vertical-first corner discarded its last valid coordinates");
        CHECK(movement.move_x == (source_screen > 1 ? 0 : corner->move_x) &&
                  movement.move_y == corner->move_y,
              "vertical-first corner sent relative motion into the losing seam");

        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, corner->vertical);
        CHECK(state.active_output == 1,
              "vertical-first corner did not cross to the target output");
        const uint8_t paired_target_screen = source_screen == 1 ? 2 : 1;
        CHECK(state.config.output[1].screen_index == paired_target_screen,
              "vertical-first corner selected the wrong paired monitor");
        movement.move_x = corner->move_x;
        movement.move_y = corner->move_y;
        CHECK(update_mouse_position(&state, &movement) == corner->horizontal,
              "continued diagonal did not reach the intended adjacent monitor");
        CHECK(state.pointer_y != MIN_SCREEN_COORD && state.pointer_y != MAX_SCREEN_COORD,
              "continued diagonal snapped its inward coordinate to a corner");
        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, corner->horizontal);
        CHECK(state.active_output == 1 &&
                  state.config.output[1].screen_index == source_screen,
              "continued diagonal did not enter the adjacent target monitor");

        state = four_screen_corner_state(corner->horizontal, corner->vertical);
        state.pointer_x = corner->x;
        state.pointer_y = corner->y;
        seam_ranges_answer_their_border(&state);
        global_state = state;
        CHECK(update_mouse_position(&state, &movement) == corner->vertical,
              "reversal setup did not choose the vertical seam");
        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, corner->vertical);
        mouse_values_t reversal = {
            .move_x = -corner->move_x,
            .move_y = -corner->move_y,
        };
        const enum screen_pos_e reverse_vertical =
            corner->vertical == TOP ? BOTTOM : TOP;
        CHECK(update_mouse_position(&state, &reversal) == reverse_vertical,
              "reversing after a vertical crossing triggered the unchosen seam");
        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, reverse_vertical);
        CHECK(state.active_output == 0 &&
                  state.config.output[0].screen_index == source_screen,
              "reversal did not return through the paired vertical seam");

        state = four_screen_corner_state(corner->horizontal, corner->vertical);
        state.pointer_x = corner->x;
        state.pointer_y = corner->y;
        movement.move_x = corner->move_x * 2;
        movement.move_y = corner->move_y / 2;
        seam_ranges_answer_their_border(&state);
        global_state = state;
        CHECK(update_mouse_position(&state, &movement) == corner->horizontal,
              "horizontal-first corner did not choose the farther overshoot");
        /* The losing axis keeps its last valid coordinate. The winning one
           does too, except a relative source keeps the overshoot Windows
           moved its cursor by (#310). */
        CHECK(state.pointer_y == corner->y &&
                  state.pointer_x == (source_screen > 1
                                          ? corner->x + corner->move_x * 2
                                          : corner->x),
              "horizontal-first corner discarded its last valid coordinates");
        CHECK(movement.move_x == corner->move_x * 2 &&
                  movement.move_y == (source_screen > 1 ? 0 : corner->move_y / 2),
              "horizontal-first corner sent relative motion into the losing seam");

        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, corner->horizontal);
        CHECK(state.active_output == 0 &&
                  state.config.output[0].screen_index == (source_screen == 1 ? 2 : 1),
              "horizontal-first corner did not enter the adjacent source monitor");
        movement.move_x = corner->move_x * 2;
        movement.move_y = corner->move_y / 2;
        CHECK(update_mouse_position(&state, &movement) == corner->vertical,
              "horizontal-first continuation did not reach the intended adjacent seam");
        CHECK(state.pointer_x != MIN_SCREEN_COORD && state.pointer_x != MAX_SCREEN_COORD,
              "horizontal-first continuation snapped its inward coordinate to a corner");
        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, corner->vertical);
        CHECK(state.active_output == 1,
              "horizontal-first continuation did not cross to the target output");
    }
}

static void test_vertical_seam_preserves_crossing_guards(void) {
    device_t state = stacked_computers_state();

    output_switches = 0;
    state.switch_lock = true;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    CHECK(output_switches == 0, "switch lock allowed a vertical crossing");

    state.switch_lock = false;
    state.gaming_mode = true;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    CHECK(output_switches == 0, "gaming mode allowed a vertical crossing");

    state.gaming_mode = false;
    state.mouse_buttons = 1;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    CHECK(output_switches == 0, "held mouse button allowed a vertical crossing");
}

static void test_jump_threshold_uses_the_vertical_seam_axis(void) {
    device_t state = stacked_computers_state();
    state.pointer_y = 10;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    mouse_values_t movement = {.move_y = -15};

    CHECK(update_mouse_position(&state, &movement) == NONE,
          "vertical crossing ignored the configured jump threshold");

    state.pointer_y = 10;
    movement.move_y = -16;
    CHECK(update_mouse_position(&state, &movement) == TOP,
          "vertical crossing did not trigger beyond the jump threshold");
}

static void test_configured_seam_maps_position_and_blocks_gaps(void) {
    device_t state = stacked_computers_state();
    state.pointer_x = MAX_SCREEN_COORD / 2;
    state.config.output[0].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 2, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    state.config.output[1].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 1, .start = 16384, .end = 32768,
    };

    output_switches = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    CHECK(output_switches == 1, "configured seam range did not cross");
    CHECK(state.pointer_x == 12288,
          "crossing position was not scaled onto the target range");
    CHECK(state.config.output[1].screen_index == 1,
          "crossing did not select the target range's screen index");

    state = stacked_computers_state();
    state.config.output[0].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 1, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    state.config.output[1].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 1, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    output_switches = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    CHECK(output_switches == 0, "monitor without a configured range crossed");

    state.pointer_y = 10;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    mouse_values_t movement = {.move_y = -16};
    const enum screen_pos_e direction = update_mouse_position(&state, &movement);
    CHECK(direction == TOP && state.pointer_y == 10,
          "blocked seam setup did not preserve the last valid crossing coordinate");
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, direction);
    CHECK(state.pointer_y == MIN_SCREEN_COORD,
          "blocked seam left the cursor frozen short of its physical edge");
}

static void test_mapped_crossing_places_cursor_on_target_monitor(void) {
    device_t state = stacked_computers_state();
    state.pointer_x = MAX_SCREEN_COORD / 2;
    state.config.output[0].screen_index = 1;
    state.config.output[0].border_direction = DH_DIRECTION_BOTTOM;
    state.config.output[1].border_direction = DH_DIRECTION_TOP;
    state.config.output[1].os = WINDOWS;
    state.config.output[0].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 2, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    state.config.output[1].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 1, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    state.config.output[0].seam_ranges[1] = (dh_seam_range_t){
        .screen_index = 1, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    state.config.output[1].seam_ranges[1] = (dh_seam_range_t){
        .screen_index = 2, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };

    placements = 0;
    output_switches = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, BOTTOM);

    CHECK(output_switches == 1, "right-pair seam did not cross to the other output");
    CHECK(placements == 1, "mapped crossing did not request target-helper placement");
    CHECK(placed_output == 1 && placed_screen == 2,
          "mapped crossing requested placement on the wrong target monitor");
    CHECK(placed_chain == DH_DIRECTION_LEFT,
          "mapped crossing did not describe the target monitor chain");
    CHECK(placed_border == DH_DIRECTION_TOP,
          "mapped crossing did not describe the target output's entry edge");
    CHECK(placed_position == 32766,
          "mapped crossing did not preserve the normalized seam position");
    CHECK(state.relative_mouse,
          "mapped crossing left target screen 2 absolute while placement was pending");
}

static void test_relative_source_crossing_waits_for_true_position(void) {
    device_t state = stacked_computers_state();
    state.active_output = 0;
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_index = 2;
    state.config.output[0].border_direction = DH_DIRECTION_TOP;
    state.config.output[0].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 2, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    state.config.output[1].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 1, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    state.relative_mouse = true;
    state.pointer_x = 4000; /* stale firmware estimate */
    state.pointer_y = MIN_SCREEN_COORD;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    source_query_available = true;
    source_queries = 0;
    output_switches = 0;
    placements = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    CHECK(output_switches == 0 && state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "relative source crossed before its helper re-anchored it");
    CHECK(source_queries == 1, "relative source crossing did not query its helper once");

    CHECK(apply_helper_cursor_position(&state, 0, 2, 20000, MIN_SCREEN_COORD,
                                       source_query_id),
          "true source position was refused");
    mouse_crossing_task(&state, 1000);
    CHECK(output_switches == 1 && placements == 1,
          "source response did not resume exactly one crossing");
    CHECK(placed_position >= 39999 && placed_position <= 40001,
          "resumed crossing did not use the helper's true source coordinate");

    mouse_crossing_task(&state, 1001);
    CHECK(output_switches == 1, "source response triggered a duplicate crossing");
}

static void test_fast_diagonal_cannot_change_screens_while_source_query_is_pending(void) {
    for (unsigned i = 0; i < sizeof corner_cases / sizeof corner_cases[0]; i++) {
        const corner_case_t *corner = &corner_cases[i];
        device_t state = four_screen_corner_state(corner->horizontal, corner->vertical);
        state.pointer_x = corner->x;
        state.pointer_y = corner->y;
        state.config.output[0].screen_index = 2;
        state.config.output[0].chain_direction = (uint8_t)dh_opposite_direction(
            (dh_direction_t)corner->horizontal);
        state.config.output[1].chain_direction = DH_DIRECTION_RIGHT;
        state.relative_mouse = true;
        memset(state.config.output[0].seam_ranges, 0,
               sizeof state.config.output[0].seam_ranges);
        memset(state.config.output[1].seam_ranges, 0,
               sizeof state.config.output[1].seam_ranges);
        const uint8_t target_screen = corner->horizontal == LEFT ? 2 : 1;
        state.config.output[0].seam_ranges[0] = (dh_seam_range_t){
            .screen_index = 2, .start = 0, .end = DH_SEAM_POSITION_MAX,
        };
        state.config.output[1].seam_ranges[0] = (dh_seam_range_t){
            .screen_index = target_screen, .start = 0, .end = DH_SEAM_POSITION_MAX,
        };
        seam_ranges_answer_their_border(&state);
        global_state = state;
        source_query_available = true;
        source_queries = 0;
        output_switches = 0;
        emitted_count = 0;
        placements = 0;

        mouse_values_t movement = {
            .move_x = corner->move_x,
            .move_y = corner->move_y,
        };
        const enum screen_pos_e first = update_mouse_position(&state, &movement);
        CHECK(first == corner->vertical,
              "fast-diagonal setup did not choose the output seam");
        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, first);
        CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING && source_queries == 1,
              "fast-diagonal setup did not leave a pending source query");

        movement = (mouse_values_t){
            .move_x = corner->move_x * 2,
            .move_y = corner->move_y / 2,
        };
        const enum screen_pos_e during_query = update_mouse_position(&state, &movement);
        if (during_query != NONE)
            seam_ranges_answer_their_border(&state);
            do_screen_switch(&state, during_query);
        CHECK(during_query == NONE,
              "a fast follow-up packet selected another seam during source re-anchor");
        CHECK(emitted_count == 0 && state.config.output[0].screen_index == 2,
              "a fast follow-up packet changed the Windows monitor during source re-anchor");
        CHECK(movement.move_x == 0 && movement.move_y == 0,
              "a fast follow-up packet moved the OS cursor during source re-anchor");

        CHECK(apply_helper_cursor_position(&state, 0, 2, corner->x, corner->y,
                                           state.cursor_crossing.query_id),
              "fast-diagonal source position was refused");
        mouse_crossing_task(&state, 1);
        CHECK(output_switches == 1 && placements == 1 && state.active_output == 1,
              "fast-diagonal source response did not resume the mapped output crossing");
        CHECK(state.config.output[1].screen_index == target_screen,
              "fast-diagonal output crossing selected the wrong target monitor");

        movement = (mouse_values_t){
            .move_x = corner->move_x,
            .move_y = corner->move_y,
        };
        const enum screen_pos_e continuation = update_mouse_position(&state, &movement);
        CHECK(continuation == corner->horizontal,
              "fast diagonal did not continue through the intended adjacent seam");
        CHECK(state.pointer_y != MIN_SCREEN_COORD && state.pointer_y != MAX_SCREEN_COORD,
              "fast diagonal resumed at a synthetic target corner");
        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, continuation);
        CHECK(state.config.output[1].screen_index == (target_screen == 1 ? 2 : 1),
              "fast diagonal did not reach the adjacent target monitor");
    }
}

static void test_relative_source_crossing_falls_back_without_helper(void) {
    device_t state = stacked_computers_state();
    state.active_output = 0;
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_index = 2;
    state.config.output[0].border_direction = DH_DIRECTION_TOP;
    state.relative_mouse = true;
    source_query_available = false;
    output_switches = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    CHECK(output_switches == 1 && state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "missing source helper stalled the firmware-only crossing");
}

static device_t pending_relative_crossing(void) {
    device_t state = stacked_computers_state();
    state.active_output = 0;
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_index = 2;
    state.config.output[0].border_direction = DH_DIRECTION_TOP;
    state.relative_mouse = true;
    source_query_available = true;
    output_switches = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    return state;
}

static void test_relative_source_crossing_falls_back_on_unavailable_reply(void) {
    device_t state = pending_relative_crossing();
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING && output_switches == 0,
          "unavailable test did not begin a pending crossing");
    mouse_crossing_query_unavailable(&state, 0, state.cursor_crossing.query_id);
    mouse_crossing_task(&state, 1);
    CHECK(output_switches == 1 && state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "unavailable source helper did not resume the fallback crossing");
}

static void test_relative_source_crossing_falls_back_on_timeout(void) {
    device_t state = pending_relative_crossing();
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING && output_switches == 0,
          "timeout test did not begin a pending crossing");
    mouse_crossing_task(&state, 29999);
    CHECK(output_switches == 0, "source query timed out before its bounded deadline");
    mouse_crossing_task(&state, 30000);
    CHECK(output_switches == 1 && state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "source query timeout trapped the cursor at the seam");
}

static void test_stranded_resuming_crossing_releases_mouse_input(void) {
    device_t state = pending_relative_crossing();
    /* Reproduce the captured failure: the pending source query times out, but
       the transition is no longer actionable when fallback tries to resume
       it. The old code let RESUMING escape this call indefinitely. */
    state.config.output[0].border_direction = DH_DIRECTION_LEFT;

    mouse_crossing_task(&state, 30000);
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "a stranded RESUMING crossing kept suppressing mouse input");

    state.pointer_x = 16000;
    state.pointer_y = 16000;
    mouse_values_t movement = {.move_x = 3, .move_y = 2};
    update_mouse_position(&state, &movement);
    CHECK(movement.move_x == 3 && movement.move_y == 2,
          "the first input after RESUMING recovery was swallowed");
}

static void test_source_response_away_from_edge_cancels_crossing(void) {
    device_t state = pending_relative_crossing();
    CHECK(apply_helper_cursor_position(&state, 0, 2, 20000, 5000,
                                       state.cursor_crossing.query_id),
          "away-from-edge source position was refused");
    mouse_crossing_task(&state, 1);
    CHECK(output_switches == 0 && state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "source response after reversing away still crossed outputs");
}

/* The helper's answer for pixel `row` of `pixels`, as the board receives it:
   the helper sends round(row * 65535 / (pixels - 1)) (cursor_placement.cpp),
   and channel.c converts that to board units. */
static int16_t helper_row_units(int row, int pixels) {
    const uint32_t sent = ((uint32_t)row * 65535u + (uint32_t)(pixels - 1) / 2) /
                          (uint32_t)(pixels - 1);
    return (int16_t)((sent * MAX_SCREEN_COORD + 32767u) / DH_SEAM_POSITION_MAX);
}

/* #321: with Windows' maths saved, the helper's answer stayed one count short
   of the edge (row 1 at speed 10, row 2 at speed 14), and every 1-count push
   re-asked and was cancelled. At every pointer speed, three monitor heights
   and both vertical edges: an answer within one count's pixels of the edge
   crosses, one a pixel further does not. */
static void test_source_response_one_count_short_still_crosses(void) {
    static const int heights[] = {1080, 1440, 2160};
    static const uint8_t mult32[DH_WINDOWS_POINTER_STEPS] = DH_WINDOWS_POINTER_MULT32;
    for (uint8_t speed = 1; speed <= DH_WINDOWS_POINTER_STEPS; speed++)
        for (size_t h = 0; h < sizeof heights / sizeof heights[0]; h++)
            for (int top = 0; top < 2; top++) {
                const int one_count = (mult32[speed - 1] + 31) / 32;
                for (int row = 0; row <= one_count + 1; row++) {
                    device_t state = stacked_computers_state();
                    const enum screen_pos_e edge = top ? TOP : BOTTOM;
                    state.active_output = 0;
                    state.config.output[0].os = WINDOWS;
                    state.config.output[0].screen_index = 2;
                    state.config.output[0].border_direction = (uint8_t)edge;
                    state.config.output[0].pointer_speed = speed;
                    state.config.output[0].monitor_size[0].width = 1920;
                    state.config.output[0].monitor_size[0].height = (uint16_t)heights[h];
                    state.relative_mouse = true;
                    source_query_available = true;
                    output_switches = 0;
                    seam_ranges_answer_their_border(&state);
                    do_screen_switch(&state, edge);
                    const int pixel = top ? row : heights[h] - 1 - row;
                    CHECK(apply_helper_cursor_position(&state, 0, 2, 20000,
                                                       helper_row_units(pixel, heights[h]),
                                                       state.cursor_crossing.query_id),
                          "source position was refused");
                    mouse_crossing_task(&state, 1);
                    CHECK((output_switches == 1) == (row <= one_count),
                          "a source answer near the edge crossed wrongly");
                }
            }
}

static void test_late_source_response_cannot_satisfy_a_new_crossing(void) {
    device_t state = pending_relative_crossing();
    const uint8_t first_query_id = state.cursor_crossing.query_id;
    mouse_crossing_task(&state, 30000);
    CHECK(output_switches == 1, "first crossing did not take its timeout fallback");

    state.active_output = 0;
    state.config.output[0].screen_index = 2;
    state.relative_mouse = true;
    state.pointer_y = MIN_SCREEN_COORD;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    const uint8_t second_query_id = state.cursor_crossing.query_id;
    CHECK(second_query_id != first_query_id &&
              state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "new crossing did not receive a distinct query id");

    CHECK(!apply_helper_cursor_position(&state, 0, 2, 5000, MIN_SCREEN_COORD,
                                        first_query_id),
          "late response from the first query was accepted by the second");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING && state.pointer_x != 5000,
          "late response changed the pending crossing state");
    mouse_crossing_task(&state, 1);
    CHECK(output_switches == 1, "late response triggered a second crossing");

    CHECK(apply_helper_cursor_position(&state, 0, 2, 20000, MIN_SCREEN_COORD,
                                       second_query_id),
          "matching response for the second query was refused");
    mouse_crossing_task(&state, 2);
    CHECK(output_switches == 2, "matching response did not resume the second crossing");
}

static void test_post_placement_refresh_cannot_satisfy_a_source_query(void) {
    device_t state = pending_relative_crossing();
    state.pointer_x = 4000;
    CHECK(!apply_helper_cursor_position(&state, 0, 2, 20000, MIN_SCREEN_COORD, 0),
          "uncorrelated post-placement refresh was accepted during a source query");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING && state.pointer_x == 4000,
          "post-placement refresh changed a pending source crossing");
    mouse_crossing_task(&state, 1);
    CHECK(output_switches == 0, "post-placement refresh resumed a source crossing");
}

static void test_pending_crossing_cancels_after_output_change(void) {
    device_t state = pending_relative_crossing();
    state.active_output = 1;
    mouse_crossing_task(&state, 30000);
    CHECK(output_switches == 0 && state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "timed-out query crossed a different active output");
}

static void test_half_configured_seam_keeps_legacy_crossing(void) {
    device_t state = stacked_computers_state();
    state.config.output[0].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 2, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };

    output_switches = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    CHECK(output_switches == 1,
          "half-configured seam trapped the cursor on the source output");
}

static void test_public_mouse_seam_matches_mkroamer_edge_map(void) {
    const int shared_pointer_positions[] = {500, 4096, 8192, 12000, 15000};
    for (unsigned i = 0; i < sizeof shared_pointer_positions / sizeof shared_pointer_positions[0];
         i++) {
        device_t state = stacked_computers_state();
        state.pointer_x = (int16_t)shared_pointer_positions[i];
        state.config.output[0].seam_ranges[0] = (dh_seam_range_t){
            .screen_index = 2, .start = 1000, .end = 32000,
        };
        state.config.output[1].seam_ranges[0] = (dh_seam_range_t){
            .screen_index = 3, .start = 12000, .end = 60000,
        };
        seam_ranges_answer_their_border(&state);

        const uint16_t source = (uint16_t)(
            ((uint32_t)state.pointer_x * DH_SEAM_POSITION_MAX + MAX_SCREEN_COORD / 2) /
            MAX_SCREEN_COORD);
        const uint16_t expected_normalized =
            mkroamer_entry(mkroamer_cross(source, 1000, 32000), 12000, 60000);
        const int expected_pointer = (int)(
            ((uint32_t)expected_normalized * MAX_SCREEN_COORD + DH_SEAM_POSITION_MAX / 2) /
            DH_SEAM_POSITION_MAX);

        output_switches = 0;
        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, TOP);
        CHECK(output_switches == 1, "mkroamer shared input did not cross the mouse seam");
        CHECK(state.pointer_x == expected_pointer,
              "public mouse seam differs from mkroamer's edge map");
        CHECK(state.config.output[1].screen_index == 3,
              "public mouse seam lost mkroamer's segment identity");
    }
}

static void test_invalid_target_screen_degrades_to_legacy_crossing(void) {
    device_t state = stacked_computers_state();
    state.config.output[0].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 2, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    state.config.output[1].screen_count = 2;
    state.config.output[1].screen_index = 1;
    state.config.output[1].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 255, .start = 0, .end = DH_SEAM_POSITION_MAX,
    };

    output_switches = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    CHECK(output_switches == 1, "invalid target screen trapped the cursor");
    CHECK(state.config.output[1].screen_index == 1,
          "invalid seam range selected a nonexistent target monitor");
}

static void test_update_and_switch_at_the_public_mouse_seam(void) {
    device_t state = side_by_side_state();
    seam_ranges_answer_their_border(&state);
    global_state = state;
    mouse_values_t movement = {.move_x = -16};

    enum screen_pos_e direction = update_mouse_position(&state, &movement);
    CHECK(direction == LEFT, "update_mouse_position did not detect the thresholded border edge");
    CHECK(state.pointer_x == 10,
          "update_mouse_position discarded the last valid X before switching");

    output_switches = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, direction);
    CHECK(output_switches == 1 && state.active_output == 1,
          "do_screen_switch did not cross from the border-adjacent monitor");
}

static void test_virtual_desktops_remain_local(void) {
    device_t state = side_by_side_state();
    output_switches = 0;
    emitted_count = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, RIGHT);
    CHECK(state.config.output[0].screen_index == 2,
          "do_screen_switch did not advance along the monitor chain");

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, LEFT);
    CHECK(state.config.output[0].screen_index == 1 && output_switches == 0,
          "do_screen_switch did not return locally to the border-adjacent monitor");
}

/* A Windows chain crossing from the main screen relies on the next relative
   report to move the cursor across when the two screens overlap in rows. When
   the next screen hangs wholly above or below it there is no row to cross on,
   so the helper places the cursor on its facing edge instead (#323). */
static void test_windows_chain_crossing_on_rows_that_do_not_meet(void) {
    device_t state = side_by_side_state();
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_count = 2;
    state.config.output[0].screen_index = 1;
    state.config.output[0].chain_direction = DH_DIRECTION_RIGHT;
    state.config.output[0].monitor_size[0] = (dh_monitor_size_t){2048, 1152};
    state.config.output[0].monitor_size[1] = (dh_monitor_size_t){1920, 1200};
    state.config.output[0].monitor_offset[1] = -1396;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = MAX_SCREEN_COORD / 2;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    placements = 0;

    do_screen_switch(&state, RIGHT);
    CHECK(state.config.output[0].screen_index == 2 && state.relative_mouse,
          "Windows chain forward did not select the second screen");
    CHECK(placements == 1 && placed_output == 0 && placed_screen == 2 &&
              placed_border == DH_DIRECTION_LEFT,
          "a second screen hanging above did not get a helper placement on its facing edge");

    /* Level screens of the same size still cross on the next relative report:
       the helper must not jump the cursor for an ordinary chain walk (#317). */
    state = side_by_side_state();
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_count = 2;
    state.config.output[0].screen_index = 1;
    state.config.output[0].chain_direction = DH_DIRECTION_RIGHT;
    state.config.output[0].monitor_size[0] = (dh_monitor_size_t){2048, 1152};
    state.config.output[0].monitor_offset[1] = 0;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = MAX_SCREEN_COORD / 2;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    placements = 0;

    do_screen_switch(&state, RIGHT);
    CHECK(state.config.output[0].screen_index == 2 && state.relative_mouse,
          "Windows chain forward did not select the second aligned screen");
    CHECK(placements == 0 && state.chain_place_pending == DH_DIRECTION_RIGHT,
          "a level Windows chain crossing placed before the next push could cross");
}

/* The reporter's desk has hidden Advanced geometry fields left at zero, so the
   board cannot tell screens apart. A chain crossing onto a relative Windows
   screen waits for the next push along the chain; across-chain motion leaves
   it waiting, and the push asks the helper to place the cursor and reads it
   back before motion resumes. */
static void test_windows_unknown_chain_places_on_the_next_push(void) {
    device_t state = side_by_side_state();
    state.active_output = 0;
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_count = 2;
    state.config.output[0].screen_index = 1;
    state.config.output[0].chain_direction = DH_DIRECTION_RIGHT;
    state.relative_mouse = false;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 12345;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    placement_query_available = true;
    placements = 0;
    emitted_count = 0;

    do_screen_switch(&state, RIGHT);
    CHECK(state.config.output[0].screen_index == 2 && state.relative_mouse &&
              placements == 0 && state.chain_place_pending == DH_DIRECTION_RIGHT,
          "unknown-geometry Windows chain crossing placed before the next push");

    mouse_values_t across = {.move_y = -10};
    const int16_t before_y = state.pointer_y;
    CHECK(update_mouse_position(&state, &across) == NONE && state.pointer_y != before_y &&
              across.move_y == -10 && state.chain_place_pending == DH_DIRECTION_RIGHT &&
              placements == 0,
          "across-chain movement did not leave the pending placement waiting");

    mouse_values_t forward = {.move_x = 10};
    CHECK(update_mouse_position(&state, &forward) == NONE && forward.move_x == 0 &&
              placements == 1 && placed_output == 0 && placed_screen == 2 &&
              placed_chain == DH_DIRECTION_RIGHT && placed_border == DH_DIRECTION_LEFT &&
              state.cursor_crossing.kind == CURSOR_CROSSING_CHAIN_PLACEMENT &&
              state.chain_place_pending == DH_DIRECTION_NONE,
          "push along the chain did not ask the helper to place the cursor");
    const uint16_t expected = (uint16_t)(
        ((uint32_t)state.pointer_y * DH_SEAM_POSITION_MAX + MAX_SCREEN_COORD / 2) /
        MAX_SCREEN_COORD);
    CHECK(placed_position == expected,
          "deferred Windows chain placement did not keep the across-chain coordinate");
    const int16_t along = (int16_t)(
        ((uint32_t)placed_position * MAX_SCREEN_COORD + 32767u) / DH_SEAM_POSITION_MAX);
    CHECK(apply_helper_cursor_position(&state, 0, 2, MIN_SCREEN_COORD, along,
                                       placement_query_id),
          "deferred Windows chain placement readback was refused");
    CHECK(state.pointer_x == MIN_SCREEN_COORD && state.pointer_y == along &&
              state.config.output[0].screen_index == 2,
          "deferred Windows chain placement readback did not sync the estimate");
    mouse_crossing_task(&state, 1);
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "deferred Windows chain placement stayed in flight after readback");

    mouse_values_t next = {.move_x = 10};
    CHECK(update_mouse_position(&state, &next) == NONE && next.move_x == 10 &&
              state.pointer_x > MIN_SCREEN_COORD,
          "motion stayed held after the helper confirmed placement");

    /* Pushing back along the chain forgets the pending placement. */
    state = side_by_side_state();
    state.active_output = 0;
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_count = 2;
    state.config.output[0].screen_index = 1;
    state.config.output[0].chain_direction = DH_DIRECTION_RIGHT;
    state.relative_mouse = false;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 12345;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    placement_query_available = true;
    placements = 0;
    do_screen_switch(&state, RIGHT);
    mouse_values_t back = {.move_x = -10};
    (void)update_mouse_position(&state, &back);
    CHECK(state.chain_place_pending == DH_DIRECTION_NONE && placements == 0,
          "a push back along the chain placed the cursor instead of forgetting the pending placement");

    /* A helper that never answers releases motion without crossing. */
    state = side_by_side_state();
    state.active_output = 0;
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_count = 2;
    state.config.output[0].screen_index = 1;
    state.config.output[0].chain_direction = DH_DIRECTION_RIGHT;
    state.relative_mouse = false;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 12345;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    placement_query_available = true;
    placements = 0;
    do_screen_switch(&state, RIGHT);
    forward = (mouse_values_t){.move_x = 10};
    (void)update_mouse_position(&state, &forward);
    mouse_crossing_task(&state, 30000);
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_IDLE &&
              state.config.output[0].screen_index == 2,
          "timed-out deferred Windows chain placement forced a crossing or stayed stuck");
    next = (mouse_values_t){.move_x = 10};
    CHECK(update_mouse_position(&state, &next) == NONE && next.move_x == 10,
          "timed-out deferred Windows chain placement kept holding motion");
    placement_query_available = false;
}

static void test_correlated_refusal_does_not_consume_the_next_place_readback(void) {
    device_t state = side_by_side_state();
    state.active_output = 0;
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_count = 2;
    state.config.output[0].screen_index = 1;
    state.config.output[0].chain_direction = DH_DIRECTION_RIGHT;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 12345;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    placement_query_available = true;
    placements = 0;
    emitted_count = 0;
    do_screen_switch(&state, RIGHT);

    mouse_values_t forward = {.move_x = 10};
    CHECK(update_mouse_position(&state, &forward) == NONE && placements == 1 &&
              state.cursor_crossing.kind == CURSOR_CROSSING_CHAIN_PLACEMENT,
          "correlated-refusal setup did not request a chain placement");
    cursor_placement_refused(&state, 0, DH_PLACE_REFUSED_HIGHER_INTEGRITY);
    mouse_crossing_task(&state, 1);
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_IDLE &&
              emitted_walk(0, 0, RIGHT),
          "correlated refusal did not finish with a Walk");

    CHECK(apply_helper_cursor_position(&state, 0, 2, 12000, 10000, 0),
          "a later normal placement readback was swallowed after a correlated refusal");
    CHECK(state.pointer_x == 12000 && state.pointer_y == 10000,
          "the later normal placement readback did not synchronise the pointer");
    placement_query_available = false;
}

/* The upper half of a trimmed seam crosses to the other computer; the rest of
   that edge is the way back along this computer's own chain. With the cursor
   below the segment, the edge is a chain crossing (no jump threshold, and a
   held button does not stop it), and the board places the cursor on its own
   main screen's facing edge at the same height. */
static void test_windows_split_seam_lower_half_takes_the_chain_back(void) {
    device_t state = side_by_side_state();
    state.active_output = 0;
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_count = 2;
    state.config.output[0].screen_index = 2;
    state.config.output[0].chain_direction = DH_DIRECTION_RIGHT;
    state.config.output[0].border_direction = DH_DIRECTION_LEFT;
    state.config.output[0].border_screen = 2;
    state.config.output[0].border_target_screen = 1;
    state.config.output[0].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 2, .direction = DH_DIRECTION_LEFT,
        .start = 0, .end = 32768,
    };
    state.config.output[1].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 1, .direction = DH_DIRECTION_RIGHT,
        .start = 0, .end = 32768,
    };
    state.config.jump_threshold = 300;
    state.relative_mouse = true;
    state.pointer_x = MIN_SCREEN_COORD;
    state.pointer_y = 20000;
    global_state = state;
    source_query_available = true;
    source_queries = 0;
    placements = 0;
    mouse_values_t movement = {.move_x = -1, .buttons = 1};

    const enum screen_pos_e direction = update_mouse_position(&state, &movement);
    CHECK(direction == LEFT,
          "lower part of a trimmed seam did not cross with the jump threshold out of the way");
    CHECK(state.pointer_x < MIN_SCREEN_COORD,
          "relative chain back did not keep its overshoot past the edge");

    do_screen_switch(&state, direction);
    CHECK(state.config.output[0].screen_index == 2 && state.relative_mouse &&
              source_queries == 1 && placements == 0,
          "lower-part seam crossing did not wait for the source cursor readback");
    CHECK(apply_helper_cursor_position(&state, 0, 2, MIN_SCREEN_COORD, 20000,
                                       source_query_id),
          "source cursor still on screen 2 at the edge was refused");
    mouse_crossing_task(&state, 1);

    const uint16_t expected = (uint16_t)(
        ((uint32_t)20000 * DH_SEAM_POSITION_MAX + MAX_SCREEN_COORD / 2) / MAX_SCREEN_COORD);
    CHECK(state.config.output[0].screen_index == 1 && !state.relative_mouse,
          "lower part of the seam did not chain back to the main screen");
    CHECK(placements == 1 && placed_output == 0 && placed_screen == 1 &&
              placed_chain == DH_DIRECTION_RIGHT && placed_border == DH_DIRECTION_RIGHT &&
              placed_position == expected,
          "chain-back did not place the cursor on the main screen's facing edge at that height");
    CHECK(state.pointer_x == MAX_SCREEN_COORD && state.pointer_y == 20000,
          "chain-back did not leave the estimate on the main screen at that height");
    source_query_available = false;
}

static void test_windows_chain_back_waits_for_the_os_cursor_edge(void) {

    device_t state = side_by_side_state();
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_index = 2;
    state.relative_mouse = true;
    state.pointer_x = 2; /* firmware estimate has run ahead of Windows */
    seam_ranges_answer_their_border(&state);
    global_state = state;
    source_query_available = true;
    source_queries = 0;
    mouse_values_t movement = {.move_x = -12};

    const enum screen_pos_e direction = update_mouse_position(&state, &movement);
    CHECK(direction == LEFT, "stale Windows estimate did not reach the chain seam");
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, direction);
    CHECK(state.config.output[0].screen_index == 2 &&
              state.cursor_crossing.phase == CURSOR_CROSSING_WAITING && source_queries == 1,
          "Windows chain-back crossed before checking the OS cursor");

    CHECK(apply_helper_cursor_position(&state, 0, 2, 5000, 100, source_query_id),
          "Windows cursor readback inside monitor 2 was refused");
    mouse_crossing_task(&state, 1);
    CHECK(state.config.output[0].screen_index == 2 && state.pointer_x == 5000 &&
              state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "Windows chain-back jumped while the OS cursor was inside monitor 2");

    state.config.jump_threshold = 100;
    state.pointer_x = 2;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, LEFT);
    CHECK(apply_helper_cursor_position(&state, 0, 2, 50, 100, source_query_id),
          "near-edge Windows cursor readback was refused");
    mouse_crossing_task(&state, 2);
    CHECK(state.config.output[0].screen_index == 2,
          "output jump threshold caused an early Windows monitor-chain crossing");

    state.pointer_x = 2;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, LEFT);
    CHECK(apply_helper_cursor_position(&state, 0, 2, MIN_SCREEN_COORD, 100,
                                       source_query_id),
          "Windows cursor readback at the edge was refused");
    mouse_crossing_task(&state, 3);
    CHECK(state.config.output[0].screen_index == 1 &&
              state.pointer_x == MAX_SCREEN_COORD && !state.relative_mouse,
          "confirmed Windows chain-back did not land at the adjacent main-monitor edge");

    source_queries = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, RIGHT);
    CHECK(state.config.output[0].screen_index == 2 && state.relative_mouse &&
              source_queries == 0,
          "Windows main-to-non-main crossing changed or queried unnecessarily");

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, LEFT);
    CHECK(apply_helper_cursor_position(&state, 0, 1, MAX_SCREEN_COORD, 100,
                                       source_query_id),
          "Windows cursor readback after natural crossing was refused");
    mouse_crossing_task(&state, 4);
    CHECK(state.active_output == 0 && state.config.output[0].screen_index == 1 &&
              state.pointer_x == MAX_SCREEN_COORD && !state.relative_mouse,
          "Windows cursor already on the main monitor caused a second crossing");
    source_query_available = false;
}

static void test_windows_chain_readback_timeout_does_not_force_a_crossing(void) {
    device_t state = side_by_side_state();
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_index = 2;
    state.relative_mouse = true;
    state.pointer_x = 2;
    source_query_available = true;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, LEFT);
    const uint8_t query_id = state.cursor_crossing.query_id;

    mouse_crossing_task(&state, 30000);
    CHECK(state.config.output[0].screen_index == 2 &&
              state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "timed-out Windows readback forced an unconfirmed chain crossing");
    CHECK(!apply_helper_cursor_position(&state, 0, 2, MIN_SCREEN_COORD, 100, query_id),
          "late Windows readback changed the expired crossing");
    source_query_available = false;
}

/* A relative chain crossing keeps its overshoot past the edge until the
   switch (#310). If the readback times out there is no switch, so the
   pointer must come back on screen, or a move back reads as a crossing. */
static void test_windows_chain_timeout_brings_the_pointer_back_on_screen(void) {
    device_t state = side_by_side_state();
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_index = 2;
    state.relative_mouse = true;
    state.pointer_x = 2;
    source_query_available = true;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    mouse_values_t left = {.move_x = -10};
    CHECK(update_mouse_position(&state, &left) == LEFT && state.pointer_x < MIN_SCREEN_COORD,
          "relative chain crossing did not keep its overshoot");
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, LEFT);
    mouse_crossing_task(&state, 30000);

    mouse_values_t back = {.move_x = 1};
    CHECK(update_mouse_position(&state, &back) == NONE && state.pointer_x >= MIN_SCREEN_COORD,
          "a timed-out chain left the pointer off screen, and a move back crossed");
    source_query_available = false;
}

static void test_windows_chain_without_helper_keeps_firmware_fallback(void) {
    device_t state = side_by_side_state();
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_index = 2;
    state.relative_mouse = true;
    source_query_available = true;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, LEFT);
    mouse_crossing_query_unavailable(&state, 0, state.cursor_crossing.query_id);
    mouse_crossing_task(&state, 1);
    CHECK(state.config.output[0].screen_index == 1 &&
              state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "Windows chain without a helper did not take its firmware fallback");
    source_query_available = false;
}

static void test_confirmed_macos_chain_forward_uses_only_helper_placement(void) {
    device_t state = side_by_side_state();
    state.active_output = 0;
    state.config.output[0].os = MACOS;
    state.config.output[0].screen_index = 1;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 12345;
    placement_query_available = true;
    placements = 0;
    emitted_count = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, RIGHT);

    CHECK(placements == 1 && state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "macOS chain-forward did not wait for correlated helper placement");
    CHECK(emitted_count == 0 && state.config.output[0].screen_index == 1,
          "macOS chain-forward emitted the legacy transition before confirmation");
    CHECK(apply_helper_cursor_position(&state, 0, 2, MIN_SCREEN_COORD, 12345,
                                       placement_query_id),
          "macOS chain-forward placement confirmation was refused");
    mouse_crossing_task(&state, 1);
    CHECK(emitted_count == 0 && state.config.output[0].screen_index == 2 &&
              state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "confirmed macOS chain-forward emitted legacy edge/nudge reports");
    CHECK(!apply_helper_cursor_position(&state, 0, 1, MAX_SCREEN_COORD, 999,
                                        placement_query_id) &&
              state.config.output[0].screen_index == 2 && state.pointer_y == 12345,
          "duplicate Mac placement response mutated the completed crossing");
    placement_query_available = false;
}

static void test_confirmed_macos_chain_back_uses_only_helper_placement(void) {
    device_t state = side_by_side_state();
    state.active_output = 0;
    state.config.output[0].os = MACOS;
    state.config.output[0].screen_index = 2;
    state.pointer_x = MIN_SCREEN_COORD;
    state.pointer_y = 23456;
    placement_query_available = true;
    placements = 0;
    emitted_count = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, LEFT);
    CHECK(placements == 1 && placed_screen == 1 && placed_border == RIGHT &&
              placed_position > 46911 && placed_position < 46914,
          "macOS chain-back did not preserve the destination-edge coordinate");
    CHECK(apply_helper_cursor_position(&state, 0, 1, MAX_SCREEN_COORD, 23456,
                                       placement_query_id),
          "macOS chain-back placement confirmation was refused");
    mouse_crossing_task(&state, 1);
    CHECK(emitted_count == 0 && state.config.output[0].screen_index == 1,
          "confirmed macOS chain-back emitted the legacy transition");
    placement_query_available = false;
}

static void test_macos_chain_fallbacks_once(void) {
    device_t state = side_by_side_state();
    state.config.output[0].os = MACOS;
    state.config.output[0].screen_index = 1;
    placement_query_available = false;
    emitted_count = 0;
    state.mouse_buttons = 1;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, RIGHT);
    CHECK(emitted_reports[0].mode == ABSOLUTE && emitted_reports[0].buttons == 1 &&
              emitted_reports[0].x == MAX_SCREEN_COORD && emitted_reports[0].y == 100,
          "Mac fallback did not emit the source edge with the held button");
    CHECK(emitted_reports[1].mode == RELATIVE && emitted_reports[1].buttons == 0 &&
              emitted_reports[1].x == 2 && emitted_reports[1].y == 0 && emitted_outputs[1] == 0,
          "Mac fallback changed the calibrated push (#319) or duplicated a held button");
    CHECK(emitted_count == 2 && state.config.output[0].screen_index == 2,
          "unavailable Mac helper did not run the legacy fallback exactly once");
    cursor_trace_test_clear();
    cursor_placement_refused(&state, 0, DH_PLACE_REFUSED_UNSPECIFIED);
    mouse_crossing_task(&state, 1);
    CHECK(test_cursor_trace_event_count == 1 &&
              test_cursor_trace_events[0].event == DH_CURSOR_TRACE_REFUSED &&
              test_cursor_trace_events[0].transition ==
                  DH_CURSOR_TRACE_REFUSAL_STALE,
          "a refused correlated request left a phantom placement pending");

    state = side_by_side_state();
    state.config.output[0].os = MACOS;
    state.config.output[0].screen_index = 1;
    placement_query_available = true;
    emitted_count = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, RIGHT);
    const uint8_t query_id = state.cursor_crossing.query_id;
    mouse_crossing_query_unavailable(&state, 0, query_id);
    mouse_crossing_task(&state, 1);
    mouse_crossing_task(&state, 2);
    CHECK(emitted_count == 2 && state.config.output[0].screen_index == 2,
          "refused Mac placement did not run the legacy fallback exactly once");

    state = side_by_side_state();
    state.config.output[0].os = MACOS;
    state.config.output[0].screen_index = 1;
    emitted_count = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, RIGHT);
    const uint8_t timed_out_id = state.cursor_crossing.query_id;
    mouse_crossing_task(&state, 30000);
    mouse_crossing_task(&state, 30001);
    CHECK(emitted_count == 2 && state.config.output[0].screen_index == 2,
          "timed-out Mac placement did not run the legacy fallback exactly once");
    CHECK(!apply_helper_cursor_position(&state, 0, 2, MIN_SCREEN_COORD, 100,
                                        timed_out_id) && emitted_count == 2,
          "late Mac placement response was accepted after fallback");
    placement_query_available = false;
}

static void test_macos_chain_holds_only_position_while_pending(void) {
    device_t state = side_by_side_state();
    state.config.output[0].os = MACOS;
    placement_query_available = true;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, RIGHT);
    mouse_values_t movement = {
        .move_x = 40, .move_y = -30, .buttons = 1, .wheel = 2, .pan = -3,
    };
    CHECK(update_mouse_position(&state, &movement) == NONE &&
              movement.move_x == 0 && movement.move_y == 0,
          "pending Mac placement did not hold positional input");
    CHECK(movement.buttons == 1 && movement.wheel == 2 && movement.pan == -3 &&
              state.mouse_buttons == 1,
          "pending Mac placement did not preserve buttons, wheel, and pan");
    placement_query_available = false;
}

static void test_macos_chain_requires_the_requested_placement_coordinate(void) {
    device_t state = side_by_side_state();
    state.config.output[0].os = MACOS;
    state.pointer_y = 12000;
    placement_query_available = true;
    emitted_count = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, RIGHT);
    CHECK(!apply_helper_cursor_position(&state, 0, 2, MIN_SCREEN_COORD, 20000,
                                        placement_query_id) &&
              state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "target-screen response falsely confirmed a refused Mac placement");
    mouse_crossing_task(&state, 30000);
    CHECK(emitted_count == 2,
          "unconfirmed Mac placement did not reach the bounded legacy fallback");
    placement_query_available = false;
}

static void test_fast_diagonal_macos_chain_uses_correlated_placement(void) {
    for (unsigned i = 0; i < sizeof corner_cases / sizeof corner_cases[0]; i++) {
        const corner_case_t *corner = &corner_cases[i];
        device_t state = four_screen_corner_state(corner->horizontal, corner->vertical);
        state.pointer_x = corner->x;
        state.pointer_y = corner->y;
        seam_ranges_answer_their_border(&state);
        global_state = state;
        output_switches = 0;
        emitted_count = 0;
        placements = 0;
        placement_query_available = false;
        mouse_values_t movement = {.move_x = corner->move_x, .move_y = corner->move_y};
        const enum screen_pos_e output_seam = update_mouse_position(&state, &movement);
        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, output_seam);
        emitted_count = 0; /* Observe only the following local chain crossing. */

        placement_query_available = true;
        movement = (mouse_values_t){.move_x = corner->move_x, .move_y = corner->move_y};
        const enum screen_pos_e chain_seam = update_mouse_position(&state, &movement);
        const int16_t preserved_along_edge = state.pointer_y;
        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, chain_seam);
        const uint8_t expected_screen = state.config.output[1].screen_index == 1 ? 2 : 1;
        const uint16_t expected_position = (uint16_t)(
            ((uint32_t)preserved_along_edge * DH_SEAM_POSITION_MAX +
             MAX_SCREEN_COORD / 2) / MAX_SCREEN_COORD);
        CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
                  placed_screen == expected_screen && placed_position == expected_position,
              "fast diagonal did not request the adjacent Mac edge position");
        const int16_t entry_x = chain_seam == RIGHT ? MIN_SCREEN_COORD : MAX_SCREEN_COORD;
        CHECK(apply_helper_cursor_position(&state, 1, expected_screen, entry_x,
                                           preserved_along_edge, placement_query_id),
              "fast-diagonal Mac placement confirmation was refused");
        mouse_crossing_task(&state, 1);
        CHECK(state.config.output[1].screen_index == expected_screen &&
                  state.pointer_y == preserved_along_edge && emitted_count == 0,
              "fast diagonal used legacy reports or lost its destination-edge coordinate");
        placement_query_available = false;
    }
}

static void test_output_arrival_ignores_reverse_jitter_until_motion_turns_inward(void) {
    device_t state = four_screen_corner_state(RIGHT, BOTTOM);
    state.active_output = 0;
    state.config.output[0].screen_index = 1;
    state.config.output[1].screen_index = 2;
    state.config.output[1].speed_y = 32;
    state.pointer_x = 6323;
    state.pointer_y = MAX_SCREEN_COORD;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    output_switches = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, BOTTOM);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2,
          "arrival-jitter setup did not enter Windows screen 2");

    mouse_values_t jitter = {.move_y = -3};
    const enum screen_pos_e bounced = update_mouse_position(&state, &jitter);
    if (bounced != NONE)
        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, bounced);
    CHECK(bounced == NONE && state.active_output == 1,
          "tiny reverse jitter immediately bounced back across the output seam");

    jitter.move_y = -3;
    CHECK(update_mouse_position(&state, &jitter) == TOP,
          "arrival guard permanently blocked a slow intentional reversal");

    mouse_values_t inward = {.move_y = 3};
    CHECK(update_mouse_position(&state, &inward) == NONE,
          "inward arrival motion unexpectedly crossed a seam");
    state.pointer_y = MIN_SCREEN_COORD;
    mouse_values_t deliberate_return = {.move_y = -16};
    CHECK(update_mouse_position(&state, &deliberate_return) == TOP,
          "arrival guard did not re-arm the seam after inward motion");
}

static void test_output_arrival_survives_perpendicular_monitor_crossing_jitter(void) {
    device_t state = four_screen_corner_state(RIGHT, BOTTOM);
    state.active_output = 0;
    state.config.output[0].os = MACOS;
    state.config.output[1].os = WINDOWS;
    state.config.output[0].screen_index = 2;
    state.config.output[1].screen_index = 1;
    state.config.output[1].chain_direction = DH_DIRECTION_RIGHT;
    state.config.output[1].speed_x = 16;
    state.config.output[1].speed_y = 32;
    state.config.enable_acceleration = true;
    state.pointer_x = 16769;
    state.pointer_y = MAX_SCREEN_COORD;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    output_switches = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, BOTTOM);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 1,
          "perpendicular-jitter setup did not enter Windows screen 1");

    state.pointer_x = 32612;
    state.pointer_y = 24;
    mouse_values_t chain_motion = {.move_x = 46, .move_y = 2};
    const enum screen_pos_e chain_seam = update_mouse_position(&state, &chain_motion);
    CHECK(chain_seam == RIGHT,
          "trace replay did not reach the adjacent Windows monitor");
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, chain_seam);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2,
          "trace replay did not enter Windows screen 2");

    state.pointer_y = 20;
    mouse_values_t reverse_jitter = {.move_y = -1};
    const enum screen_pos_e bounced = update_mouse_position(&state, &reverse_jitter);
    if (bounced != NONE)
        seam_ranges_answer_their_border(&state);
        do_screen_switch(&state, bounced);
    CHECK(bounced == NONE && state.active_output == 1,
          "perpendicular monitor crossing jitter cleared the output-arrival guard");
}

/* Entering B main from A installs an upward arrival guard. If the user then
   moves along B's own monitor chain to monitor 2 and comes back to monitor 1,
   that is a deliberate round trip, not arrival jitter. Moving up must reach A
   instead of remaining blocked by the guard from the original arrival. */
static void test_output_arrival_guard_clears_after_returning_to_the_arrival_monitor(void) {
    device_t state = side_by_side_state();
    state.active_output = 0;
    state.config.output[0].screen_count = 2;
    state.config.output[0].screen_index = 1;
    state.config.output[0].os = MACOS;
    state.config.output[0].chain_direction = DH_DIRECTION_RIGHT;
    state.config.output[0].border_direction = DH_DIRECTION_BOTTOM;
    state.config.output[1].screen_count = 2;
    state.config.output[1].screen_index = 1;
    state.config.output[1].os = WINDOWS;
    state.config.output[1].chain_direction = DH_DIRECTION_RIGHT;
    state.config.output[1].border_direction = DH_DIRECTION_TOP;
    for (uint8_t output = 0; output <= 1; output++) {
        state.config.output[output].seam_ranges[0] = (dh_seam_range_t){
            .screen_index = 1,
            .start = 0,
            .end = DH_SEAM_POSITION_MAX,
        };
        state.config.output[output].seam_ranges[1] = (dh_seam_range_t){0};
    }
    seam_ranges_answer_their_border(&state);
    global_state = state;
    state.pointer_x = 16000;
    state.pointer_y = MAX_SCREEN_COORD;

    do_screen_switch(&state, BOTTOM);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 1 &&
              state.output_arrival_guard == DH_DIRECTION_TOP,
          "the output crossing did not arrive on B main with an upward guard");

    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 16000;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, RIGHT);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2,
          "the first local chain crossing did not reach B monitor 2");

    source_query_available = true;
    source_query_id = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, LEFT);
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_CHAIN_REANCHOR &&
              source_query_id != 0,
          "the return chain crossing did not ask the Windows source");
    CHECK(apply_helper_cursor_position(&state, 1, 2, MIN_SCREEN_COORD, 16000,
                                       source_query_id),
          "the Windows source position on monitor 2 was refused");
    mouse_crossing_task(&state, 1);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 1,
          "the return chain crossing did not restore B main");
    CHECK(state.output_arrival_guard == DH_DIRECTION_NONE,
          "returning through B's monitor chain left the initial arrival guard armed");

    state.pointer_x = 16000;
    state.pointer_y = MIN_SCREEN_COORD;
    seam_ranges_answer_their_border(&state);
    mouse_values_t up = {.move_y = -10};
    CHECK(update_mouse_position(&state, &up) == TOP,
          "the old arrival guard still blocked a deliberate upward crossing to A");
    source_query_available = false;
}

/* A mapped legacy seam can name monitor 2 while monitor 1 is still remembered
   on the target. The arrival guard must remember monitor 2, and a withheld
   reverse crossing must restore that monitor with the guard. Only a real
   monitor-chain round trip back to monitor 2 clears the guard. */
static void test_output_arrival_tracks_the_mapped_monitor_through_a_withheld_crossing(void) {
    device_t state;
    memset(&state, 0, sizeof state);
    state.active_output = 0;
    state.config.jump_threshold = 5;
    state.pointer_x = 16000;
    state.pointer_y = MAX_SCREEN_COORD;

    output_t *a = &state.config.output[0];
    a->screen_count = 1;
    a->screen_index = 1;
    a->os = MACOS;
    a->border_direction = DH_DIRECTION_BOTTOM;
    a->border_screen = 1;
    a->seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 1,
        .direction = DH_DIRECTION_BOTTOM,
        .start = 0,
        .end = DH_SEAM_POSITION_MAX,
    };

    output_t *b = &state.config.output[1];
    b->number = 1;
    b->screen_count = 2;
    b->screen_index = 1;
    b->os = WINDOWS;
    b->chain_direction = DH_DIRECTION_RIGHT;
    b->border_direction = DH_DIRECTION_TOP;
    b->border_screen = 2;
    b->pointer_speed = 10;
    b->speed_x = 16;
    b->speed_y = 32;
    b->monitor_size[0] = (dh_monitor_size_t){2560, 1440};
    b->monitor_size[1] = (dh_monitor_size_t){2560, 1440};
    b->seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 2,
        .direction = DH_DIRECTION_TOP,
        .start = 0,
        .end = DH_SEAM_POSITION_MAX,
    };
    global_state = state;
    helper_absent[0] = false;
    helper_absent[1] = false;
    source_query_available = true;
    source_query_retries = 0;

    do_screen_switch(&state, BOTTOM);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2 &&
              state.output_arrival_guard == DH_DIRECTION_TOP,
          "the mapped legacy seam did not arrive on B monitor 2 with an upward guard");

    state.pointer_x = 16000;
    state.pointer_y = MIN_SCREEN_COORD;
    mouse_values_t reverse = {.move_y = -10};
    CHECK(process_mouse_position(&state, &reverse) == TOP &&
              state.cursor_crossing.kind == CURSOR_CROSSING_SOURCE_REANCHOR,
          "reversing through the arrival seam did not query B's source first");
    CHECK(apply_helper_cursor_position(&state, 1, 2, 16000, 10000, source_query_id),
          "B's interior source position was refused");
    mouse_crossing_task(&state, 1);
    CHECK(state.output_arrival_guard == DH_DIRECTION_TOP,
          "a withheld reverse crossing cleared the arrival guard");

    state.pointer_x = MIN_SCREEN_COORD;
    state.pointer_y = 16000;
    source_query_id = 0;
    do_screen_switch(&state, LEFT);
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_CHAIN_REANCHOR &&
              source_query_id != 0,
          "leaving B monitor 2 did not ask the Windows source");
    CHECK(apply_helper_cursor_position(&state, 1, 2, MIN_SCREEN_COORD, 16000,
                                       source_query_id),
          "B monitor 2's seam position was refused");
    mouse_crossing_task(&state, 1);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 1,
          "B monitor 2 did not return to B monitor 1");
    CHECK(state.output_arrival_guard == DH_DIRECTION_TOP,
          "leaving the arrival monitor cleared the guard before the monitor was revisited");

    do_screen_switch(&state, RIGHT);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2,
          "B monitor 1 did not return to B monitor 2");
    CHECK(state.output_arrival_guard == DH_DIRECTION_NONE,
          "returning to the mapped arrival monitor left the guard armed");

    state.pointer_x = 16000;
    state.pointer_y = MIN_SCREEN_COORD;
    mouse_values_t small_reverse = {.move_y = -3};
    CHECK(process_mouse_position(&state, &small_reverse) == TOP,
          "the stale arrival guard still blocked a deliberate reverse crossing");
    source_query_available = false;
}

static void test_relative_source_query_retries_transient_interboard_pressure(void) {
    device_t state = stacked_computers_state();
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_index = 2;
    state.relative_mouse = true;
    state.pointer_y = MIN_SCREEN_COORD;
    source_query_available = true;
    source_query_retries = 1;
    source_queries = 0;
    output_switches = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    CHECK(output_switches == 0 && source_queries == 1 &&
              state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "transient inter-board pressure immediately used stale-coordinate fallback");
    mouse_crossing_task(&state, 30000);
    CHECK(output_switches == 0 && source_queries == 2 &&
              state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "query sent at the enqueue deadline timed out before its response window");
    CHECK(apply_helper_cursor_position(&state, 0, 2, 12000, MIN_SCREEN_COORD,
                                       state.cursor_crossing.query_id),
          "retried source query response was refused");
    mouse_crossing_task(&state, 30001);
    CHECK(output_switches == 1,
          "retried source query did not complete the mapped output crossing");
    source_query_retries = 0;
    source_query_available = false;
}

static void test_relative_source_query_pressure_has_a_bounded_fallback(void) {
    device_t state = stacked_computers_state();
    state.config.output[0].os = WINDOWS;
    state.config.output[0].screen_index = 2;
    state.relative_mouse = true;
    state.pointer_y = MIN_SCREEN_COORD;
    source_query_available = true;
    source_query_retries = 100;
    output_switches = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    mouse_crossing_task(&state, 30000);
    mouse_crossing_task(&state, 30001);
    CHECK(output_switches == 1 && state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "persistent inter-board pressure trapped the cursor past the enqueue deadline");
    source_query_retries = 0;
    source_query_available = false;
}

static void test_crossing_emits_source_park_and_maps_legacy_entry(void) {
    device_t state = side_by_side_state();
    state.pointer_y = 10000;
    state.config.output[0].border = (border_size_t){0, 20000};
    state.config.output[1].border = (border_size_t){1000, 21000};
    emitted_count = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, LEFT);
    CHECK(emitted_count == 1 && emitted_outputs[0] == 0,
          "crossing did not park the source cursor before selecting the destination");
    CHECK(state.active_output == 1 && state.pointer_x == MAX_SCREEN_COORD &&
              state.pointer_y == 11000,
          "crossing did not complete the real legacy entry mapping");
}

/* #310's layout: [Mac TL][Mac TR*] over [Win BL][Win BR*]. Each chain runs
   left from its main screen, and each screen touches the one above or below. */
static device_t two_by_two_state(void) {
    device_t state;
    memset(&state, 0, sizeof state);
    state.config.jump_threshold = 5;
    for (uint8_t output = 0; output <= 1; output++) {
        state.config.output[output] = (output_t){
            .number = output, .screen_count = 2, .screen_index = 1,
            .speed_x = 1, .speed_y = 1,
            .border = {MIN_SCREEN_COORD, MAX_SCREEN_COORD},
            .os = output == 0 ? WINDOWS : MACOS,
            .chain_direction = DH_DIRECTION_LEFT,
            .border_direction = output == 0 ? DH_DIRECTION_TOP : DH_DIRECTION_BOTTOM,
        };
        for (uint8_t screen = 1; screen <= 2; screen++)
            state.config.output[output].seam_ranges[screen - 1] = (dh_seam_range_t){
                .screen_index = screen, .start = 0, .end = DH_SEAM_POSITION_MAX,
            };
    }
    return state;
}

/* True when output's reports from `from` on are an absolute report at the
   edge, then a relative push, toward direction: one helper-free walk step. */
static bool emitted_walk(uint8_t output, int from, enum screen_pos_e direction) {
    int i = from;
    while (i < emitted_count && emitted_outputs[i] != output)
        i++;
    if (i + 1 >= emitted_count || emitted_reports[i].mode != ABSOLUTE ||
        emitted_reports[i].x != (direction == LEFT ? MIN_SCREEN_COORD : MAX_SCREEN_COORD))
        return false;
    const mouse_report_t *push = &emitted_reports[i + 1];
    return emitted_outputs[i + 1] == output && push->mode == RELATIVE && push->y == 0 &&
           (direction == LEFT ? push->x < 0 : push->x > 0);
}

/* #324: the helper can decline a mapped placement. The board must fall back
   to the same Walk it uses without a helper, including into Windows screen 2
   where relative mode makes a stale estimate especially hard to recover. */
static device_t windows_second_screen_placement_desk(void) {
    device_t state = side_by_side_state();
    state.active_output = 0;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 16000;
    state.config.output[0].os = MACOS;
    state.config.output[0].screen_count = 2;
    state.config.output[0].screen_index = 1;
    state.config.output[0].chain_direction = DH_DIRECTION_LEFT;
    state.config.output[0].border_direction = DH_DIRECTION_RIGHT;
    state.config.output[1].os = WINDOWS;
    state.config.output[1].screen_count = 2;
    state.config.output[1].screen_index = 1;
    state.config.output[1].chain_direction = DH_DIRECTION_RIGHT;
    state.config.output[1].border_direction = DH_DIRECTION_LEFT;
    state.config.output[1].border_screen = 2;
    state.config.output[1].pointer_speed = 10;
    state.config.output[1].monitor_size[0] = (dh_monitor_size_t){1920, 1080};
    state.config.output[1].monitor_size[1] = (dh_monitor_size_t){1920, 1080};
    state.config.output[0].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 1, .direction = DH_DIRECTION_RIGHT,
        .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    state.config.output[1].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 2, .direction = DH_DIRECTION_LEFT,
        .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    return state;
}

static device_t windows_main_placement_desk(void) {
    device_t state = windows_second_screen_placement_desk();
    state.config.output[1].border_screen = 1;
    state.config.output[1].seam_ranges[0] = (dh_seam_range_t){
        .screen_index = 1, .direction = DH_DIRECTION_LEFT,
        .start = 0, .end = DH_SEAM_POSITION_MAX,
    };
    return state;
}

static void test_refused_main_placement_starts_the_walk_with_an_absolute_report(void) {
    device_t state = windows_main_placement_desk();
    global_state = state;
    placements = 0;
    emitted_count = 0;

    do_screen_switch(&state, RIGHT);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 1 &&
              placements == 1,
          "setup did not enter Windows main through helper placement");
    emitted_count = 0;
    cursor_trace_test_clear();

    cursor_placement_refused(&state, 1, DH_PLACE_REFUSED_HIGHER_INTEGRITY);
    /* The PLACE's paired q=0 readback sees the cursor on the main monitor, but
       it is not where the user entered. It must not replace the saved entry
       point before the refusal is processed. */
    (void)apply_helper_cursor_position(&state, 1, 1, 12000, 8000, 0);
    mouse_crossing_task(&state, 1);

    CHECK(emitted_count == 1 && emitted_outputs[0] == 1 &&
              emitted_reports[0].mode == ABSOLUTE &&
              emitted_reports[0].x == MIN_SCREEN_COORD &&
              emitted_reports[0].y == 16000,
          "refused placement on Windows main did not anchor the entry point absolutely");
    CHECK(test_cursor_trace_event_count == 1 &&
              test_cursor_trace_events[0].event == DH_CURSOR_TRACE_REFUSED &&
              test_cursor_trace_events[0].transition ==
                  DH_CURSOR_TRACE_REFUSAL_WALKED,
          "refused placement on Windows main was not recorded as walked");
}

static void test_late_refusal_readback_cannot_overwrite_the_walk(void) {
    device_t state = windows_main_placement_desk();
    global_state = state;
    placements = 0;
    emitted_count = 0;
    do_screen_switch(&state, RIGHT);
    CHECK(state.active_output == 1 && placements == 1,
          "late-readback setup did not cross into Windows main");
    emitted_count = 0;

    cursor_placement_refused(&state, 1, DH_PLACE_REFUSED_HIGHER_INTEGRITY);
    mouse_crossing_task(&state, 1);
    CHECK(emitted_count == 1 && state.pointer_x == MIN_SCREEN_COORD &&
              state.pointer_y == 16000,
          "late-readback setup did not preserve the Walk entry point");
    CHECK(!apply_helper_cursor_position(&state, 1, 1, 12000, 8000, 0),
          "late post-refusal readback was accepted after the Walk");
    CHECK(state.pointer_x == MIN_SCREEN_COORD && state.pointer_y == 16000,
          "late post-refusal readback overwrote the Walk entry point");
}

static void test_helper_loss_forgets_a_refusal_readback_that_can_no_longer_arrive(void) {
    device_t state = windows_main_placement_desk();
    global_state = state;
    placements = 0;
    emitted_count = 0;
    do_screen_switch(&state, RIGHT);
    CHECK(state.active_output == 1 && placements == 1,
          "helper-loss setup did not cross into Windows main");
    cursor_placement_refused(&state, 1, DH_PLACE_REFUSED_SECURE_DESKTOP);
    mouse_crossing_task(&state, 1);

    cursor_placement_forget_readbacks(&state);

    CHECK(apply_helper_cursor_position(&state, 1, 1, 12000, 8000, 0),
          "a new helper session's normal placement readback was still swallowed");
    CHECK(state.pointer_x == 12000 && state.pointer_y == 8000,
          "the new helper session's readback did not synchronise the pointer");
}

static void test_refused_windows_placement_walks_to_the_arrival_monitor(void) {
    device_t state = windows_second_screen_placement_desk();
    global_state = state;
    output_switches = 0;
    placements = 0;
    emitted_count = 0;

    do_screen_switch(&state, RIGHT);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2 &&
              state.relative_mouse && placements == 1,
          "setup did not enter Windows screen 2 through helper placement");
    emitted_count = 0;
    cursor_trace_test_clear();

    cursor_placement_refused(&state, 1, DH_PLACE_REFUSED_HIGHER_INTEGRITY);
    mouse_crossing_task(&state, 1);

    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2 &&
              state.relative_mouse,
          "refused placement lost the selected Windows monitor");
    CHECK(emitted_walk(1, 0, RIGHT),
          "refused Windows placement did not Walk from the main monitor to screen 2");
    CHECK(test_cursor_trace_event_count == 1 &&
              test_cursor_trace_events[0].event == DH_CURSOR_TRACE_REFUSED &&
              test_cursor_trace_events[0].query_id ==
                  DH_PLACE_REFUSED_HIGHER_INTEGRITY &&
              test_cursor_trace_events[0].move_x == 1 &&
              test_cursor_trace_events[0].move_y == 2 &&
              test_cursor_trace_events[0].direction == RIGHT &&
              test_cursor_trace_events[0].transition ==
                  DH_CURSOR_TRACE_REFUSAL_WALKED,
          "used refusal was not traced with its output, monitor, travel, and outcome");

    const int walked_reports = emitted_count;
    cursor_placement_refused(&state, 1, DH_PLACE_REFUSED_HIGHER_INTEGRITY);
    mouse_crossing_task(&state, 2);
    CHECK(emitted_count == walked_reports,
          "a duplicate refusal walked the cursor a second time");
    CHECK(test_cursor_trace_event_count == 2 &&
              test_cursor_trace_events[1].event == DH_CURSOR_TRACE_REFUSED &&
              test_cursor_trace_events[1].move_x == 1 &&
              test_cursor_trace_events[1].move_y == 2 &&
              test_cursor_trace_events[1].direction == RIGHT &&
              test_cursor_trace_events[1].transition ==
                  DH_CURSOR_TRACE_REFUSAL_STALE,
          "duplicate refusal lost its target metadata or was not traced as stale");
}

static void test_refusal_after_crossing_back_is_stale(void) {
    device_t state = windows_second_screen_placement_desk();
    global_state = state;
    placements = 0;
    do_screen_switch(&state, RIGHT);
    CHECK(state.active_output == 1 && placements == 1,
          "stale-refusal setup did not cross into Windows");

    state.pointer_x = MIN_SCREEN_COORD;
    state.pointer_y = 16000;
    do_screen_switch(&state, LEFT);
    CHECK(state.active_output == 0 && state.config.output[0].screen_index == 1,
          "stale-refusal setup did not cross back out of Windows");
    emitted_count = 0;
    cursor_trace_test_clear();

    cursor_placement_refused(&state, 1, DH_PLACE_REFUSED_SECURE_DESKTOP);
    mouse_crossing_task(&state, 1);

    CHECK(state.active_output == 0 && emitted_count == 0,
          "a refusal for the output already left moved the cursor");
    CHECK(test_cursor_trace_event_count == 1 &&
              test_cursor_trace_events[0].event == DH_CURSOR_TRACE_REFUSED &&
              test_cursor_trace_events[0].query_id ==
                  DH_PLACE_REFUSED_SECURE_DESKTOP &&
              test_cursor_trace_events[0].move_x == 1 &&
              test_cursor_trace_events[0].move_y == 2 &&
              test_cursor_trace_events[0].direction == RIGHT &&
              test_cursor_trace_events[0].transition ==
                  DH_CURSOR_TRACE_REFUSAL_STALE,
          "refusal after crossing back lost its target metadata or was not traced as stale");
}

static void test_pending_refusal_becomes_stale_at_the_next_crossing(void) {
    device_t state = windows_main_placement_desk();
    global_state = state;
    placements = 0;
    emitted_count = 0;
    do_screen_switch(&state, RIGHT);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 1 &&
              placements == 1,
          "pending-refusal setup did not cross into Windows");
    emitted_count = 0;
    cursor_trace_test_clear();

    cursor_placement_refused(&state, 1, DH_PLACE_REFUSED_SECURE_DESKTOP);
    state.pointer_x = MIN_SCREEN_COORD;
    state.pointer_y = 16000;
    do_screen_switch(&state, LEFT);
    mouse_crossing_task(&state, 1);

    CHECK(state.active_output == 0 && emitted_count == 1 &&
              emitted_outputs[0] == 1 && emitted_reports[0].mode == ABSOLUTE,
          "a pending refusal walked the output after the user crossed away");
    CHECK(test_cursor_trace_event_count > 0 &&
              test_cursor_trace_events[0].event == DH_CURSOR_TRACE_REFUSED &&
              test_cursor_trace_events[0].query_id ==
                  DH_PLACE_REFUSED_SECURE_DESKTOP &&
              test_cursor_trace_events[0].move_x == 1 &&
              test_cursor_trace_events[0].move_y == 1 &&
              test_cursor_trace_events[0].direction == RIGHT &&
              test_cursor_trace_events[0].transition ==
                  DH_CURSOR_TRACE_REFUSAL_STALE,
          "a pending refusal cleared by the next crossing was not traced as stale");
}

/* macOS puts an absolute report on the display its cursor is on. With no
   helper to place it, the board must walk from the screen it left (#310). */
static void test_helper_free_mac_arrival_walks_to_the_mapped_screen(void) {
    device_t state = two_by_two_state();
    state.config.output[0].screen_index = 2;          /* on Windows BL */
    state.relative_mouse = true;
    state.pointer_x = MAX_SCREEN_COORD / 2;
    state.pointer_y = MIN_SCREEN_COORD;
    helper_absent[1] = true;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    emitted_count = 0;
    placements = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);

    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2,
          "helper-free crossing up from Windows BL did not select Mac TL");
    CHECK(emitted_walk(1, 0, LEFT),
          "helper-free Mac arrival did not walk from TR, where its cursor was, to TL");

    /* And back: TL was left last, so arriving on TR walks right. */
    state.active_output = 0;
    state.config.output[0].screen_index = 1;          /* on Windows BR */
    state.relative_mouse = false;
    state.output_arrival_guard = DH_DIRECTION_NONE;
    state.pointer_y = MIN_SCREEN_COORD;
    emitted_count = 0;
    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);
    CHECK(state.config.output[1].screen_index == 1 && emitted_walk(1, 0, RIGHT),
          "helper-free Mac arrival did not walk from TL back to TR");
    helper_absent[1] = false;
}

/* Windows puts an absolute report on its main screen, and the source park is
   absolute, so a helper-free arrival on Windows BL walks from BR (#310). */
static void test_helper_free_windows_arrival_walks_from_the_main_screen(void) {
    device_t state = two_by_two_state();
    state.active_output = 1;
    state.config.output[1].screen_index = 2;          /* on Mac TL */
    state.config.output[0].screen_index = 2;          /* Windows' last guess */
    state.pointer_x = MAX_SCREEN_COORD / 2;
    state.pointer_y = MAX_SCREEN_COORD;
    helper_absent[0] = true;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    emitted_count = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, BOTTOM);

    CHECK(state.active_output == 0 && state.config.output[0].screen_index == 2 &&
              state.relative_mouse,
          "helper-free crossing down from Mac TL did not select Windows BL");
    CHECK(emitted_walk(0, 0, LEFT),
          "helper-free Windows arrival did not walk from BR to BL");
    /* The hardware report: the old 10-count pushes showed as a jump. */
    int first_push = 0;
    while (first_push < emitted_count && emitted_reports[first_push].mode != RELATIVE)
        first_push++;
    CHECK(first_push < emitted_count && emitted_reports[first_push].x == -2,
          "Windows walk push is not 2 counts");
    /* The hardware report: it landed mid-height at the far right, not under
       where it left the Mac. */
    CHECK(state.pointer_x == MAX_SCREEN_COORD / 2 && state.pointer_y == MIN_SCREEN_COORD,
          "Windows walk did not bring the cursor back under where it left the Mac");
    /* Back along the seam by counts, then past the top edge, where Windows
       stops it whatever its speed. The walk's one nudge of 2 counts at speed
       1 left it at MAX - 1 (#318). */
    const mouse_report_t *back = &emitted_reports[emitted_count - 2];
    const mouse_report_t *up = &emitted_reports[emitted_count - 1];
    CHECK(back->mode == RELATIVE && back->x == MAX_SCREEN_COORD / 2 - (MAX_SCREEN_COORD - 1) &&
              back->y == 0 && up->mode == RELATIVE && up->x == 0 && up->y <= -MAX_SCREEN_COORD,
          "Windows walk did not move back along the seam, then onto the top edge");
    /* The hardware trace: a move down with 2 counts right went straight back. */
    mouse_values_t jitter = {.move_x = 2, .move_y = 15};
    CHECK(update_mouse_position(&state, &jitter) == NONE,
          "a small move after a Windows walk crossed back to the main screen");
    helper_absent[0] = false;
}

/* With no seam map the board keeps Windows' remembered screen, but the source
   park put the cursor on the main one, so a legacy arrival walks too (#310). */
static void test_helper_free_legacy_windows_arrival_walks_from_the_main_screen(void) {
    device_t state = two_by_two_state();
    memset(state.config.output[0].seam_ranges, 0, sizeof state.config.output[0].seam_ranges);
    memset(state.config.output[1].seam_ranges, 0, sizeof state.config.output[1].seam_ranges);
    state.active_output = 1;
    state.config.output[0].screen_index = 2;
    state.pointer_x = MAX_SCREEN_COORD / 2;
    state.pointer_y = MAX_SCREEN_COORD;
    helper_absent[0] = true;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    emitted_count = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, BOTTOM);

    CHECK(state.active_output == 0 && state.config.output[0].screen_index == 2 &&
              emitted_walk(0, 0, LEFT),
          "helper-free legacy Windows arrival did not walk from BR to BL");
    helper_absent[0] = false;
}

/* With a helper, PLACE does the work; a walk would fight it. Nothing else is
   sent on a relative source either: its park would be an absolute report, and
   Windows folds one of those onto its main monitor, so the park would move the
   cursor to the wrong screen of the computer the user just left. */
static void test_helper_arrival_does_not_walk(void) {
    device_t state = two_by_two_state();
    state.config.output[0].screen_index = 2;
    state.relative_mouse = true;
    state.pointer_x = MAX_SCREEN_COORD / 2;
    seam_ranges_answer_their_border(&state);
    global_state = state;
    emitted_count = 0;
    placements = 0;

    seam_ranges_answer_their_border(&state);
    do_screen_switch(&state, TOP);

    CHECK(placements == 1 && emitted_count == 0,
          "a helper-placed arrival also walked");

    /* The same crossing off an absolute source still parks the cursor. */
    device_t absolute = two_by_two_state();
    absolute.config.output[0].screen_index = 2;
    absolute.pointer_x = MAX_SCREEN_COORD / 2;
    seam_ranges_answer_their_border(&absolute);
    global_state = absolute;
    emitted_count = 0;
    placements = 0;

    seam_ranges_answer_their_border(&absolute);
    do_screen_switch(&absolute, TOP);

    CHECK(placements == 1 && emitted_count == 1 && emitted_reports[0].mode == ABSOLUTE,
          "an absolute source arrival lost its park");
}

int main(void) {
    test_boot_mouse_stops_at_configured_computer_seam();
    test_crossing_emits_source_park_and_maps_legacy_entry();
    test_helper_free_mac_arrival_walks_to_the_mapped_screen();
    test_helper_free_windows_arrival_walks_from_the_main_screen();
    test_helper_free_legacy_windows_arrival_walks_from_the_main_screen();
    test_refused_main_placement_starts_the_walk_with_an_absolute_report();
    test_late_refusal_readback_cannot_overwrite_the_walk();
    test_helper_loss_forgets_a_refusal_readback_that_can_no_longer_arrive();
    test_refused_windows_placement_walks_to_the_arrival_monitor();
    test_pending_refusal_becomes_stale_at_the_next_crossing();
    test_refusal_after_crossing_back_is_stale();
    test_helper_arrival_does_not_walk();
    test_update_and_switch_at_the_public_mouse_seam();
    test_virtual_desktops_remain_local();
    test_windows_chain_crossing_on_rows_that_do_not_meet();
    test_windows_unknown_chain_places_on_the_next_push();
    test_correlated_refusal_does_not_consume_the_next_place_readback();
    test_windows_split_seam_lower_half_takes_the_chain_back();
    test_windows_chain_back_waits_for_the_os_cursor_edge();
    test_windows_chain_readback_timeout_does_not_force_a_crossing();
    test_windows_chain_timeout_brings_the_pointer_back_on_screen();
    test_windows_chain_without_helper_keeps_firmware_fallback();
    test_confirmed_macos_chain_forward_uses_only_helper_placement();
    test_confirmed_macos_chain_back_uses_only_helper_placement();
    test_macos_chain_fallbacks_once();
    test_macos_chain_holds_only_position_while_pending();
    test_macos_chain_requires_the_requested_placement_coordinate();
    test_fast_diagonal_macos_chain_uses_correlated_placement();
    test_output_arrival_ignores_reverse_jitter_until_motion_turns_inward();
    test_output_arrival_survives_perpendicular_monitor_crossing_jitter();
    test_output_arrival_guard_clears_after_returning_to_the_arrival_monitor();
    test_output_arrival_tracks_the_mapped_monitor_through_a_withheld_crossing();
    test_relative_source_query_retries_transient_interboard_pressure();
    test_relative_source_query_pressure_has_a_bounded_fallback();
    test_perpendicular_seam_crosses_from_any_monitor();
    test_diagonal_push_uses_the_larger_overshoot();
    test_non_transition_and_guarded_edges_clamp_normally();
    test_diagonal_corner_continues_without_a_synthetic_adjacent_seam();
    test_vertical_seam_preserves_crossing_guards();
    test_jump_threshold_uses_the_vertical_seam_axis();
    test_configured_seam_maps_position_and_blocks_gaps();
    test_mapped_crossing_places_cursor_on_target_monitor();
    test_relative_source_crossing_waits_for_true_position();
    test_fast_diagonal_cannot_change_screens_while_source_query_is_pending();
    test_relative_source_crossing_falls_back_without_helper();
    test_relative_source_crossing_falls_back_on_unavailable_reply();
    test_relative_source_crossing_falls_back_on_timeout();
    test_stranded_resuming_crossing_releases_mouse_input();
    test_source_response_away_from_edge_cancels_crossing();
    test_source_response_one_count_short_still_crosses();
    test_late_source_response_cannot_satisfy_a_new_crossing();
    test_post_placement_refresh_cannot_satisfy_a_source_query();
    test_pending_crossing_cancels_after_output_change();
    test_half_configured_seam_keeps_legacy_crossing();
    test_public_mouse_seam_matches_mkroamer_edge_map();
    test_invalid_target_screen_degrades_to_legacy_crossing();
    if (failures) return 1;
    printf("mouse_seam_test: all checks passed\n");
    return 0;
}
