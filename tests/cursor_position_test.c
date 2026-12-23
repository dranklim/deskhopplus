/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include <stdio.h>

#include "main.h"

/* mouse.h drags in the flash hardware headers, which the tests do not have. */
void do_screen_switch(device_t *, int);
enum screen_pos_e update_mouse_position(device_t *, mouse_values_t *);

device_t global_state;
static int failures;

static mouse_report_t reports_sent[8];
static int reports_sent_count;

void output_mouse_report(mouse_report_t *report, device_t *state) {
    (void)state;
    if (reports_sent_count < 8)
        reports_sent[reports_sent_count] = *report;
    reports_sent_count++;
}
void set_active_output(device_t *state, uint8_t output) { state->active_output = output; }
/* Named, and filled field by field: MSVC takes neither typeof nor a compound
   literal here, and this file has to build under it. */
typedef struct {
    uint8_t output, screen, chain, border;
    uint16_t position;
} placement_t;
static placement_t places[8];
static int places_count;

void channel_place_cursor(uint8_t o, uint8_t s, uint8_t c, uint8_t b, uint16_t p) {
    if (places_count < 8) {
        places[places_count].output = o;
        places[places_count].screen = s;
        places[places_count].chain = c;
        places[places_count].border = b;
        places[places_count].position = p;
    }
    places_count++;
}
static bool queries_sent;
static uint8_t last_query_id;

cursor_query_result_t channel_query_cursor(uint8_t o, uint8_t q) {
    (void)o;
    if (!queries_sent)
        return CURSOR_QUERY_UNAVAILABLE;
    last_query_id = q;
    return CURSOR_QUERY_SENT;
}
bool channel_place_cursor_correlated(uint8_t o, uint8_t s, uint8_t c,
                                     uint8_t b, uint16_t p, uint8_t q) {
    (void)o; (void)s; (void)c; (void)b; (void)p; (void)q; return false;
}
bool channel_output_helper_present(uint8_t o) { (void)o; return true; }

#define CHECK(condition, message) do { if (!(condition)) { \
    fprintf(stderr, "FAIL: %s\n", message); failures++; } } while (0)

static device_t two_monitor_output(uint8_t os) {
    device_t state = {0};
    state.config.output[0].screen_count = 2;
    state.config.output[0].os = os;
    return state;
}

static void receive_position(device_t *state, uint8_t output, uint8_t screen,
                             uint16_t x, uint16_t y) {
    uart_packet_t packet = {.data = {output, screen}};
    packet.data16[1] = x;
    packet.data16[2] = y;
    packet.data[6] = 0;
    handle_cursor_position_msg(&packet, state);
}

static void test_windows_secondary_helper_position_selects_relative_reports(void) {
    device_t state = two_monitor_output(WINDOWS);
    state.config.output[0].screen_index = 2; /* selected by the placement */
    receive_position(&state, 0, 2, 12000, 16000);
    CHECK(state.config.output[0].screen_index == 2,
          "helper position did not select monitor 2");
    CHECK(dh_mouse_reports_are_relative(state.relative_mouse, state.gaming_mode),
          "helper placement on monitor 2 left the next report absolute");
}

static void test_macos_secondary_helper_position_keeps_absolute_reports(void) {
    device_t state = two_monitor_output(MACOS);
    state.config.output[0].screen_index = 2;
    state.relative_mouse = true; /* mode carried from a Windows secondary */
    receive_position(&state, 0, 2, 12000, 16000);
    CHECK(!dh_mouse_reports_are_relative(state.relative_mouse, state.gaming_mode),
          "macOS helper placement inherited Windows relative report mode");
}

static void test_primary_helper_position_restores_absolute_reports(void) {
    device_t state = two_monitor_output(MACOS);
    state.config.output[0].screen_index = 1;
    state.relative_mouse = true;
    receive_position(&state, 0, 1, 12000, 16000);
    CHECK(!dh_mouse_reports_are_relative(state.relative_mouse, state.gaming_mode),
          "helper placement on the primary monitor left the next report relative");
}

static void test_uncorrelated_placement_readback_cannot_rewind_selected_screen(void) {
    device_t state = two_monitor_output(MACOS);
    state.config.output[0].screen_index = 1;
    state.pointer_x = 0;
    state.pointer_y = MAX_SCREEN_COORD;

    receive_position(&state, 0, 2, 0, 32000);

    CHECK(state.config.output[0].screen_index == 1,
          "uncorrelated placement readback rewound the selected monitor");
    CHECK(state.pointer_x == 0 && state.pointer_y == MAX_SCREEN_COORD,
          "uncorrelated placement readback rewound the selected coordinates");
}

static void test_stale_inactive_output_position_is_ignored(void) {
    device_t state = two_monitor_output(MACOS);
    state.pointer_x = 7000;
    state.pointer_y = 8000;
    state.config.output[1].screen_count = 2;
    state.config.output[1].os = WINDOWS;

    receive_position(&state, 1, 2, 12000, 16000);

    CHECK(state.pointer_x == 7000 && state.pointer_y == 8000,
          "inactive output response rewound the active cursor");
    CHECK(!dh_mouse_reports_are_relative(state.relative_mouse, state.gaming_mode),
          "inactive output response changed the active report mode");
}

static void test_invalid_output_position_is_ignored(void) {
    device_t state = two_monitor_output(MACOS);
    state.config.output[0].screen_index = 1;
    state.pointer_x = 7000;
    state.pointer_y = 8000;

    receive_position(&state, 2, 1, 12000, 16000);

    CHECK(state.config.output[0].screen_index == 1,
          "invalid output response changed the selected monitor");
    CHECK(state.pointer_x == 7000 && state.pointer_y == 8000,
          "invalid output response rewound the cursor");
}

/* The desk this came from: B's main screen (1) and a second screen (2) to its
   right, both in Windows, the second one hung high enough that Windows puts
   the main screen to its left. The left edge of screen 2 is a seam onto A's
   main screen. Pushing the cursor left off screen 2, Windows hands it to
   screen 1, so the helper answers "screen 1, x = 32767". Read as "not at the
   seam" that cancelled the crossing and left the user on B, which is the
   report: sliding left off B's second screen never reached A. */
static device_t the_desk(void) {
    device_t state = {0};
    state.active_output = 1; /* B */
    state.relative_mouse = true; /* Windows, on B's second screen */
    state.config.jump_threshold = 300;
    state.pointer_x = 200;
    state.pointer_y = 16000;

    output_t *b = &state.config.output[1];
    b->number = 1;
    b->os = WINDOWS;
    b->screen_count = 2;
    b->screen_index = 2;
    b->chain_direction = DH_DIRECTION_RIGHT;
    b->border_direction = DH_DIRECTION_LEFT;
    b->border_screen = 2;
    b->border_target_screen = 1;
    b->border_direction_2 = DH_DIRECTION_TOP;
    b->border_screen_2 = 1;
    b->border_target_screen_2 = 1;
    b->pointer_speed = 10;
    b->monitor_size[0] = (dh_monitor_size_t){2560, 1440};
    b->monitor_size[1] = (dh_monitor_size_t){2560, 1600};
    b->monitor_offset[1] = -1600;
    b->seam_ranges[0] = (dh_seam_range_t){2, DH_DIRECTION_LEFT, 0, 65535};
    b->seam_ranges[1] = (dh_seam_range_t){1, DH_DIRECTION_TOP, 0, 65535};

    output_t *a = &state.config.output[0];
    a->number = 0;
    a->os = WINDOWS;
    a->screen_count = 2;
    a->screen_index = 1;
    a->chain_direction = DH_DIRECTION_LEFT;
    a->border_direction = DH_DIRECTION_RIGHT;
    a->border_screen = 1;
    a->border_target_screen = 2;
    a->border_direction_2 = DH_DIRECTION_BOTTOM;
    a->border_screen_2 = 1;
    a->border_target_screen_2 = 1;
    a->monitor_size[0] = (dh_monitor_size_t){2560, 1440};
    a->monitor_size[1] = (dh_monitor_size_t){2560, 1600};
    a->seam_ranges[0] = (dh_seam_range_t){1, DH_DIRECTION_RIGHT, 0, 65535};
    a->seam_ranges[1] = (dh_seam_range_t){1, DH_DIRECTION_BOTTOM, 0, 65535};
    return state;
}

static void test_a_slip_onto_the_computers_own_screen_still_crosses(void) {
    device_t state = the_desk();

    queries_sent = true;
    do_screen_switch(&state, LEFT);
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "left off B's screen 2 did not ask the helper where the cursor was");
    CHECK(state.active_output == 1, "crossed before the helper answered");

    /* The helper: the cursor is on screen 1, at the edge facing screen 2. */
    CHECK(apply_helper_cursor_position(&state, 1, 1, 32767, 16000, last_query_id),
          "the helper's answer about the slip was refused");
    mouse_crossing_task(&state, 0);
    queries_sent = false;

    CHECK(state.active_output == 0, "the slip onto B's own main screen left the cursor on B");
    CHECK(state.config.output[0].screen_index == 1,
          "the crossing did not land on A's main screen");
}

/* The same slip, but landing inside the main screen instead of its edge — what
   the helper log actually shows: "screen=1 x=58620 y=1486" (29310, 743 here,
   board units) a few hundred milliseconds after an arrival on screen 2. The
   user slid off the seam; the answer says the OS cursor is somewhere else on
   the same computer. The crossing must still complete. */
static void test_a_slip_into_the_middle_of_the_own_screen_still_crosses(void) {
    device_t state = the_desk();

    queries_sent = true;
    do_screen_switch(&state, LEFT);
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "left off B's screen 2 did not ask the helper where the cursor was");

    CHECK(apply_helper_cursor_position(&state, 1, 1, 29310, 743, last_query_id),
          "the helper's answer about the slip was refused");
    mouse_crossing_task(&state, 0);
    queries_sent = false;

    CHECK(state.active_output == 0, "a slip into B's own main screen left the cursor on B");
    CHECK(state.config.output[0].screen_index == 1,
          "the crossing did not land on A's main screen");
}

/* The slip must not move the board's pointer to where Windows dropped the OS
   cursor: that is a corner of the other screen, and the crossing would arrive
   at the top of the target screen. The height the user left at is the board's
   own pointer, and that is what the crossing carries. */
static void test_a_slip_keeps_the_height_the_user_left_at(void) {
    device_t state = the_desk();
    state.pointer_y = 16000;

    queries_sent = true;
    do_screen_switch(&state, LEFT);
    places_count = 0;
    CHECK(apply_helper_cursor_position(&state, 1, 1, 29310, 743, last_query_id),
          "the helper's answer about the slip was refused");
    CHECK(state.pointer_y > 14000,
          "the slip moved the board's pointer to the OS cursor's corner");
    mouse_crossing_task(&state, 0);
    queries_sent = false;

    CHECK(state.active_output == 0, "the slip left the cursor on B");
    bool at_the_height = false;
    for (int i = 0; i < places_count && i < 8; i++)
        if (places[i].output == 0 && places[i].position > 24000)
            at_the_height = true;
    CHECK(at_the_height, "the crossing did not arrive at the height the user left at");
}

/* Below the seam segment a slip onto this computer's own screen is what the
   user asked for: the answer naming that screen is the truth to follow. */
static void test_a_slip_below_the_seam_follows_the_cursor_to_this_computer(void) {
    device_t state = the_desk();
    state.config.output[1].seam_ranges[0].end = 8000; /* the seam is the top part only */
    state.pointer_y = 30000; /* the bottom tenth of B's second screen */

    queries_sent = true;
    do_screen_switch(&state, LEFT);
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "left off the part of the edge below the seam did not ask the helper");
    places_count = 0;
    CHECK(apply_helper_cursor_position(&state, 1, 1, 29310, 743, last_query_id),
          "the helper's answer below the seam was refused");
    mouse_crossing_task(&state, 0);
    queries_sent = false;

    CHECK(state.active_output == 1, "a slip below the seam still crossed to the other computer");
    CHECK(state.config.output[1].screen_index == 1,
          "the board did not follow the cursor onto B's own main screen");
    /* And not in the corner Windows dropped it in. Screen 2 hangs wholly above
       screen 1 here (1600 tall at offset -1600) so no row is shared: the two
       edges facing each other are screen 2's bottom and screen 1's top, and the
       distance from them scales. Leaving the lower quarter of the screen above
       lands in the upper quarter of the one below, spread out — neither in the
       OS's corner nor clamped to the main screen's top row. */
    CHECK(places_count == 1, "the slip placed the cursor more than once");
    CHECK(places_count == 1 && places[0].output == 1 && places[0].screen == 1 &&
              places[0].border == DH_DIRECTION_RIGHT && places[0].position > 0 &&
              places[0].position < 8192,
          "leaving the lower part of the screen above did not land in the upper part of the one below");
    CHECK(state.pointer_y > 0 && state.pointer_y < 4096,
          "the estimate did not move to the row the cursor was placed on");
}

/* Leaving a Windows second monitor must not send an absolute report. A helper
   log from the desk this was reported on shows the cursor at the main
   monitor's right edge 51 px down (2047, 51 in its pixels) after every
   crossing attempt: that is the park coordinate, delivered absolute and
   folded by Windows onto its main monitor. */
static void test_leaving_a_windows_second_screen_sends_no_absolute_report(void) {
    device_t state = the_desk();

    queries_sent = false; /* no helper session: the crossing goes straight through */
    reports_sent_count = 0;
    do_screen_switch(&state, LEFT);
    queries_sent = false;

    CHECK(state.active_output == 0, "left off B's screen 2 did not cross");
    bool parked_absolutely = false;
    for (int i = 0; i < reports_sent_count && i < 8; i++)
        if (reports_sent[i].mode != RELATIVE)
            parked_absolutely = true;
    CHECK(!parked_absolutely,
          "leaving a Windows second screen sent an absolute report, which Windows puts on the main monitor");
}

/* The speeds and the pointer step the page writes for an output: without them
   a report of `move_y = 300` moves the board's estimate not one unit. */
static void give_a_its_speeds(device_t *state) {
    output_t *a = &state->config.output[0];
    a->speed_x = 16;
    a->speed_y = 28;
    a->pointer_speed = 10;
}

static void test_a_push_at_an_edge_that_answers_nothing_asks_the_helper(void) {
    device_t state = the_desk();
    give_a_its_speeds(&state);
    state.active_output = 0;          /* A */
    state.relative_mouse = true;      /* Windows, believed on A's second screen */
    state.config.output[0].screen_index = 2;
    state.pointer_y = 32767;          /* at the bottom edge of what the user sees */
    state.pointer_x = 16000;
    queries_sent = true;
    last_query_id = 0;
    places_count = 0;

    mouse_values_t down = {.move_y = 300};
    const enum screen_pos_e direction = update_mouse_position(&state, &down);
    CHECK(direction == NONE, "the bottom seam crossed from a screen it does not live on");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "a push at an edge that answers nothing never asked which screen the cursor is on");
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC,
          "the push asked the helper something other than which screen the cursor is on");
    CHECK(last_query_id != 0, "the question carried no id the helper could answer");
    CHECK(state.active_output == 0, "the board crossed before the helper answered");

    /* The helper: the cursor is on A's main screen, sitting on its bottom edge. */
    CHECK(apply_helper_cursor_position(&state, 0, 1, 16000, 32767, last_query_id),
          "the answer about which screen the cursor is on was refused");
    CHECK(state.config.output[0].screen_index == 1, "the answer did not correct the screen");
    CHECK(!state.relative_mouse, "the corrected main screen still reports relative moves");
    CHECK(places_count == 0, "a screen sync placed the cursor, which it must not");

    /* And the push the user made is made, from the screen the cursor is on. */
    mouse_crossing_task(&state, 0);
    CHECK(state.active_output == 1, "the push the screen sync was asked about crossed nothing");
    CHECK(state.config.output[1].screen_index == 1, "it did not land on B's main screen");
    queries_sent = false;
}

static void test_a_push_that_crosses_asks_nothing(void) {
    device_t state = the_desk();
    give_a_its_speeds(&state);
    state.active_output = 0;
    state.relative_mouse = false;
    state.config.output[0].screen_index = 1;
    state.pointer_y = 32767;
    queries_sent = true;
    last_query_id = 0;
    places_count = 0;

    mouse_values_t down = {.move_y = 300};
    const enum screen_pos_e direction = update_mouse_position(&state, &down);
    CHECK(direction == BOTTOM, "the bottom seam did not fire from the screen it lives on");
    CHECK(last_query_id == 0 && state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "a push that does cross asked the helper which screen the cursor is on");
    do_screen_switch(&state, direction);
    CHECK(state.active_output == 1, "the bottom edge did not cross to B's main screen");
    queries_sent = false;
}

/* The answer naming the screen the board already had changes nothing: the push
   crossed nothing then, and it crosses nothing now. */
static void test_a_push_at_an_edge_with_no_seam_on_its_own_screen_changes_nothing(void) {
    device_t state = the_desk();
    give_a_its_speeds(&state);
    state.active_output = 0;
    state.relative_mouse = true;
    state.config.output[0].screen_index = 2;
    state.pointer_x = 0;              /* the far edge of A's second screen: no seam */
    state.pointer_y = 16000;
    queries_sent = true;
    last_query_id = 0;
    places_count = 0;

    mouse_values_t left = {.move_x = -300};
    const enum screen_pos_e direction = update_mouse_position(&state, &left);
    CHECK(direction == NONE, "the far edge of A's second screen crossed something");
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC,
          "the far edge of a screen with no seam did not ask which screen the cursor is on");

    CHECK(apply_helper_cursor_position(&state, 0, 2, 0, 16000, last_query_id),
          "the answer naming the screen the board already had was refused");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_CANCELLED,
          "an answer that names the same screen left the crossing open");
    mouse_crossing_task(&state, 0);
    CHECK(state.active_output == 0, "a push at an edge with no seam crossed to B");
    CHECK(places_count == 0, "a screen sync placed the cursor, which it must not");
    queries_sent = false;
}

/* An edge with no seam in that direction on any screen of the output — a
   monitor's own outer edge — has nothing to ask about. Asking there would put
   a query on every push against it, and a query on every push is a question
   whose answer changes nothing. */
static void test_a_push_at_an_outer_edge_asks_nothing(void) {
    device_t state = the_desk();
    give_a_its_speeds(&state);
    state.active_output = 0;
    state.relative_mouse = true;
    state.config.output[0].screen_index = 1;
    state.pointer_y = 0;             /* the top of A's main screen: no seam there */
    state.pointer_x = 16000;
    queries_sent = true;
    last_query_id = 0;
    places_count = 0;

    mouse_values_t up = {.move_y = -300};
    const enum screen_pos_e direction = update_mouse_position(&state, &up);
    CHECK(direction == NONE, "an edge with no seam anywhere on the output crossed something");
    CHECK(last_query_id == 0 && state.cursor_crossing.phase == CURSOR_CROSSING_IDLE,
          "a push at an edge no screen has a seam on asked which screen the cursor is on");
    queries_sent = false;
}

/* A screen sync is a question, not a crossing: the pointer keeps moving while
   the answer is out. Holding it would freeze the cursor for the whole timeout
   every time the answer is slow or never arrives — and that push crosses
   nothing, so there is nothing to hold it for. */
static void test_the_pointer_is_not_held_while_a_screen_sync_is_out(void) {
    device_t state = the_desk();
    give_a_its_speeds(&state);
    state.active_output = 0;
    state.relative_mouse = true;
    state.config.output[0].screen_index = 2;
    state.pointer_y = 32767;
    state.pointer_x = 16000;
    queries_sent = true;
    last_query_id = 0;
    places_count = 0;

    mouse_values_t down = {.move_y = 300};
    (void)update_mouse_position(&state, &down);
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC,
          "no screen sync was out to hold the pointer for");
    const uint8_t out_query = state.cursor_crossing.query_id;
    const int16_t x_before = state.pointer_x;

    mouse_values_t side = {.move_x = 200};
    const enum screen_pos_e direction = update_mouse_position(&state, &side);
    CHECK(direction == NONE, "a move beside a pending question crossed something");
    CHECK(state.pointer_x != x_before,
          "the pointer was held for a question that crosses nothing");
    CHECK(state.cursor_crossing.query_id == out_query &&
              state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "motion disturbed the answer that is still out");
    queries_sent = false;
}

int main(void) {
    test_windows_secondary_helper_position_selects_relative_reports();
    test_macos_secondary_helper_position_keeps_absolute_reports();
    test_primary_helper_position_restores_absolute_reports();
    test_stale_inactive_output_position_is_ignored();
    test_invalid_output_position_is_ignored();
    test_uncorrelated_placement_readback_cannot_rewind_selected_screen();
    test_a_slip_onto_the_computers_own_screen_still_crosses();
    test_a_slip_into_the_middle_of_the_own_screen_still_crosses();
    test_a_slip_keeps_the_height_the_user_left_at();
    test_a_slip_below_the_seam_follows_the_cursor_to_this_computer();
    test_leaving_a_windows_second_screen_sends_no_absolute_report();
    test_a_push_at_an_edge_that_answers_nothing_asks_the_helper();
    test_a_push_that_crosses_asks_nothing();
    test_a_push_at_an_edge_with_no_seam_on_its_own_screen_changes_nothing();
    test_a_push_at_an_outer_edge_asks_nothing();
    test_the_pointer_is_not_held_while_a_screen_sync_is_out();
    if (failures) return 1;
    puts("cursor_position_test: all checks passed");
    return 0;
}
