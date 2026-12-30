/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include <stdio.h>

#include "dh_place.h"
#include "main.h"
#include "protocol.h"

/* mouse.h drags in the flash hardware headers, which the tests do not have. */
void do_screen_switch(device_t *, int);
enum screen_pos_e update_mouse_position(device_t *, mouse_values_t *);
enum screen_pos_e process_mouse_position(device_t *, mouse_values_t *);
void handle_cursor_refused_msg(uart_packet_t *, device_t *);

device_t global_state;
static int failures;

static mouse_report_t reports_sent[8];
static uint8_t reports_sent_active_output[8];
static bool reports_sent_relative[8];
static int reports_sent_count;

void output_mouse_report(mouse_report_t *report, device_t *state) {
    if (reports_sent_count < 8) {
        reports_sent[reports_sent_count] = *report;
        reports_sent_active_output[reports_sent_count] = state->active_output;
        reports_sent_relative[reports_sent_count] = state->relative_mouse;
    }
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
static int queries_sent_count;

cursor_query_result_t channel_query_cursor(uint8_t o, uint8_t q) {
    (void)o;
    if (!queries_sent)
        return CURSOR_QUERY_UNAVAILABLE;
    queries_sent_count++;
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

/* The user's trimmed diagonal desk: B's screen 2 left edge is the seam on its
   upper half and B's own chain back on its lower half, with no saved screen
   sizes or offsets (the helper's Windows maths is used as unset). */
static device_t trimmed_desk(void) {
    device_t state = the_desk();
    output_t *b = &state.config.output[1];
    output_t *a = &state.config.output[0];
    b->speed_x = 16;
    b->speed_y = 28;
    b->monitor_size[0] = (dh_monitor_size_t){0, 0};
    b->monitor_size[1] = (dh_monitor_size_t){0, 0};
    b->monitor_offset[1] = 0;
    a->monitor_size[0] = (dh_monitor_size_t){0, 0};
    a->monitor_size[1] = (dh_monitor_size_t){0, 0};
    a->monitor_offset[1] = 0;
    b->seam_ranges[0] = (dh_seam_range_t){2, DH_DIRECTION_LEFT, 0, 32768};
    a->seam_ranges[0] = (dh_seam_range_t){1, DH_DIRECTION_RIGHT, 0, 32768};
    return state;
}

/* Touching a screen's outer edge asks a screen sync, and the user can move
   on before the answer comes back. At B's second screen the right edge has no
   seam of its own, but B's main screen chains right onto it, so a right push
   there asks where the cursor really is. Sliding left before the answer
   arrives puts the Windows cursor on B's main screen at its top-right corner,
   and the late answer names that screen and corner. Believing it rewound the
   board's own height on B's second screen to the top, and the push the answer
   was asked about was replayed from the main screen, leaving the pointer in
   B's upper half — where a left slide is the seam onto A. An answer that comes
   after the pointer has left the edge it was asked about is stale: it must
   not move the screen, the pointer or replay the old push. */
static void test_a_stale_screen_sync_answer_does_not_rewind_the_pointer(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 18000; /* the lower half of B's second screen */
    queries_sent = true;
    last_query_id = 0;
    places_count = 0;

    mouse_values_t right = {.move_x = 20};
    CHECK(update_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
              state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
              state.cursor_crossing.direction == RIGHT,
          "a right push at the outer edge did not ask which screen the cursor is on");
    const uint8_t sync_query = last_query_id;
    CHECK(sync_query != 0, "the screen sync carried no query id");

    mouse_values_t left = {.move_x = -20};
    for (int i = 0; i < 10; i++)
        CHECK(update_mouse_position(&state, &left) == NONE,
              "the left slide crossed while still away from the edge");
    const int16_t x_before = state.pointer_x;
    CHECK(x_before < MAX_SCREEN_COORD - 1000 && state.pointer_y == 18000,
          "the left slide did not carry the pointer off the right edge at that height");

    /* The helper's late answer: Windows has put the relative cursor on B's
       main screen at the top-right corner closest to the edge it left. */
    (void)apply_helper_cursor_position(&state, 1, 1, MAX_SCREEN_COORD, 0, sync_query);
    CHECK(state.config.output[1].screen_index == 2,
          "a stale screen sync rewound the screen to B's main screen");
    CHECK(state.pointer_x == x_before && state.pointer_y == 18000,
          "a stale screen sync rewound the pointer to the OS cursor's corner");
    mouse_crossing_task(&state, 0);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2 &&
              state.relative_mouse,
          "a stale screen sync replayed the old right push into B's other screen");
    CHECK(state.pointer_y == 18000,
          "a stale screen sync left the pointer at the OS cursor's corner height");
    queries_sent = false;
}

/* Moving along the edge while a screen sync is out makes its answer stale
   too: the question was asked at the old height, and the late answer must
   not carry that old corner position back onto the pointer. */
static void test_a_screen_sync_answer_after_moving_along_the_edge_is_stale(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 18000;
    queries_sent = true;
    last_query_id = 0;
    places_count = 0;

    mouse_values_t right = {.move_x = 20};
    CHECK(update_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    const uint8_t sync_query = last_query_id;
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC && sync_query != 0,
          "a right push at the outer edge did not ask which screen the cursor is on");

    mouse_values_t down = {.move_y = 20};
    for (int i = 0; i < 5; i++)
        CHECK(update_mouse_position(&state, &down) == NONE,
              "moving down along the edge crossed something");
    const int16_t y_before = state.pointer_y;
    CHECK(state.pointer_x == MAX_SCREEN_COORD && y_before > 18000,
          "the downward move did not carry the pointer along the edge");

    (void)apply_helper_cursor_position(&state, 1, 1, MAX_SCREEN_COORD, 0, sync_query);
    CHECK(state.config.output[1].screen_index == 2,
          "an answer after moving along the edge rewound the screen");
    CHECK(state.pointer_x == MAX_SCREEN_COORD && state.pointer_y == y_before,
          "an answer after moving along the edge rewound the pointer height");
    mouse_crossing_task(&state, 0);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2 &&
              state.relative_mouse && state.pointer_y == y_before,
          "an answer after moving along the edge replayed the old push");
    queries_sent = false;
}

/* With no question out, even a push that arrives diagonally at an edge the
   pointer already sits on must ask: there is no existing question to protect
   from replacement, and stopping there would otherwise leave the screen
   unsynced. */
static void test_a_diagonal_push_along_an_edge_asks_when_idle(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 18000;
    queries_sent = true;
    last_query_id = 0;

    mouse_values_t diagonal = {.move_x = 20, .move_y = 20};
    CHECK(update_mouse_position(&state, &diagonal) == NONE,
          "a diagonal push along B's second screen outer edge crossed something");
    CHECK(state.pointer_x == MAX_SCREEN_COORD && state.pointer_y > 18000,
          "the diagonal push did not move along the edge");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
              state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
              state.cursor_crossing.direction == RIGHT && last_query_id != 0,
          "the first push along the edge did not ask which screen the cursor is on");
    queries_sent = false;
}

/* The report that first carries the pointer onto the edge must ask, even
   though it moved the pointer: if the user stops there, no later report will
   repeat the push. A drag along the edge afterwards must not re-ask. */
static void test_reaching_the_edge_asks_once_even_when_the_report_moved(void) {
    device_t state = trimmed_desk();
    state.pointer_x = (int16_t)(MAX_SCREEN_COORD - 100);
    state.pointer_y = 18000;
    queries_sent = true;
    last_query_id = 0;

    mouse_values_t right = {.move_x = 20};
    CHECK(update_mouse_position(&state, &right) == NONE,
          "reaching B's second screen outer edge crossed something");
    const uint8_t sync_query = last_query_id;
    CHECK(state.pointer_x == MAX_SCREEN_COORD,
          "the report did not reach the edge");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
              state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
              state.cursor_crossing.direction == RIGHT && sync_query != 0,
          "the report that reached the edge did not ask which screen the cursor is on");

    mouse_values_t down = {.move_y = 20};
    CHECK(update_mouse_position(&state, &down) == NONE,
          "dragging along the edge crossed something");
    CHECK(last_query_id == sync_query &&
              state.cursor_crossing.query_id == sync_query,
          "dragging along the edge replaced the screen sync question");
    queries_sent = false;
}

/* The production report path delivers the report and runs the crossing it
   chose as one locked step: the report must go out while the old output is
   still active, then the switch must be visible before the call returns, with
   no report-active window left behind. */
static void test_process_report_delivers_before_switching_and_clears_active(void) {
    device_t state = the_desk();
    give_a_its_speeds(&state);
    state.active_output = 0;
    state.relative_mouse = false;
    state.config.output[0].screen_index = 1;
    state.pointer_y = MAX_SCREEN_COORD;
    queries_sent = true;
    reports_sent_count = 0;

    mouse_values_t down = {.move_y = 300};
    CHECK(process_mouse_position(&state, &down) == BOTTOM,
          "the production path did not choose the bottom crossing");
    CHECK(reports_sent_count >= 1,
          "the production path did not deliver the report");
    CHECK(reports_sent_active_output[0] == 0,
          "the report was delivered after the screen switch instead of before it");
    CHECK(state.active_output == 1,
          "the production path did not carry out the crossing it chose");
    CHECK(!state.mouse_report_active,
          "the production path left the report-active flag set");
    queries_sent = false;
}

/* Leaving a relative Windows monitor must not send the crossing movement to
   Windows before the helper has confirmed which monitor holds the cursor.
   The second monitor sits beside its main monitor in Windows' coordinates, so
   that movement itself is what drops the cursor on the main monitor before
   the source query comes back. Withhold the movement, keep wheel/pan/buttons,
   and let the helper place the destination. */
static void test_windows_output_crossing_queries_before_moving_to_the_main_monitor(void) {
    device_t state = the_desk();
    output_t *b = &state.config.output[1];
    b->speed_x = 16;
    b->speed_y = 28;
    state.pointer_x = MIN_SCREEN_COORD;
    state.pointer_y = 16000;
    queries_sent = true;
    last_query_id = 0;
    reports_sent_count = 0;
    places_count = 0;

    mouse_values_t left = {.move_x = -300, .wheel = 1, .pan = -1};
    CHECK(process_mouse_position(&state, &left) == LEFT,
          "the production path did not choose the B monitor 2 seam");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
              last_query_id != 0 && state.active_output == 1,
          "the Windows source was not checked before crossing");
    CHECK(reports_sent_count == 1,
          "the crossing did not preserve the non-motion part of the report");
    CHECK(reports_sent_count == 1 && reports_sent[0].x == 0 &&
              reports_sent[0].y == 0 && reports_sent[0].wheel == 1 &&
              reports_sent[0].pan == -1,
          "crossing movement reached Windows and put its cursor on the main monitor "
          "before the source check");
    /* The log's protocol answer (62411, 2459) in board units. */
    CHECK(apply_helper_cursor_position(&state, 1, 1, 31206, 1230, last_query_id),
          "the log's B main monitor answer was refused");
    mouse_crossing_task(&state, 1);
    CHECK(state.active_output == 0 && state.config.output[0].screen_index == 1,
          "the source re-anchor did not finish the crossing on A's main monitor");
    CHECK(places_count == 2 && places[0].output == 1 && places[0].screen == 2 &&
              places[1].output == 0 && places[1].screen == 1,
          "the crossing did not re-anchor B monitor 2 before placing A's main monitor");
    queries_sent = false;
}

/* The v1.25 log shows the timing hole left by suppressing only the report
   that finally exceeds jump_threshold. Each smaller push at Windows monitor
   2's seam was forwarded, so Windows crossed onto its own main monitor before
   the helper was queried. With a helper present, the first push beyond the
   screen edge must start the source transaction without forwarding motion. */
static void test_windows_secondary_seam_queries_before_subthreshold_motion(void) {
    device_t state = the_desk();
    output_t *b = &state.config.output[1];
    b->speed_x = 16;
    b->speed_y = 28;
    b->pointer_speed = 10;
    state.pointer_x = MIN_SCREEN_COORD;
    state.pointer_y = 16000;
    queries_sent = true;
    last_query_id = 0;
    reports_sent_count = 0;
    places_count = 0;

    mouse_values_t left = {.move_x = -8};
    CHECK(process_mouse_position(&state, &left) == LEFT,
          "a small push past the Windows seam did not start the source transaction");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
              last_query_id != 0 && state.active_output == 1,
          "the Windows source was not queried before the small push reached its main monitor");
    CHECK(reports_sent_count == 1 && reports_sent[0].x == 0 &&
              reports_sent[0].y == 0,
          "a sub-threshold push reached Windows and moved its cursor onto its main monitor");

    CHECK(apply_helper_cursor_position(&state, 1, 2, MIN_SCREEN_COORD, 16000,
                                       last_query_id),
          "the source monitor at its edge was refused");
    mouse_crossing_task(&state, 1);
    CHECK(state.active_output == 0 && state.config.output[0].screen_index == 1,
          "the corrected Windows seam push did not cross to A's main monitor");
    CHECK(places_count == 1 && places[0].output == 0 && places[0].screen == 1,
          "the corrected Windows seam push did not place the cursor on A's main monitor");
    queries_sent = false;
}

/* The timing hole is specific to a seam that runs along Windows' monitor
   chain, where a forwarded report can enter the adjacent monitor before the
   source query. A perpendicular seam cannot change the source monitor, so it
   must keep the configured jump threshold. */
static void test_windows_secondary_perpendicular_seam_keeps_jump_threshold(void) {
    device_t state = the_desk();
    output_t *b = &state.config.output[1];
    b->speed_x = 16;
    b->speed_y = 28;
    b->pointer_speed = 10;
    b->border_direction = DH_DIRECTION_TOP;
    b->border_screen = 2;
    b->border_direction_2 = DH_DIRECTION_NONE;
    b->seam_ranges[0] = (dh_seam_range_t){2, DH_DIRECTION_TOP, 0, DH_SEAM_POSITION_MAX};
    state.pointer_x = 16000;
    state.pointer_y = MIN_SCREEN_COORD;
    queries_sent = true;
    last_query_id = 0;
    reports_sent_count = 0;

    mouse_values_t up = {.move_y = -1};
    CHECK(process_mouse_position(&state, &up) == NONE,
          "a small perpendicular push crossed without meeting the jump threshold");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_IDLE && last_query_id == 0,
          "a sub-threshold perpendicular push queried the source helper");
    CHECK(reports_sent_count == 1 && reports_sent[0].y != 0,
          "a sub-threshold perpendicular push was withheld from Windows");
    queries_sent = false;
}

/* Withholding the crossing movement leaves Windows on the source monitor.
   An answer at the seam confirms that the source is now ready to cross. */
static void test_withheld_windows_crossing_accepts_a_source_answer_at_the_seam(void) {
    device_t state = the_desk();
    output_t *b = &state.config.output[1];
    b->speed_x = 16;
    b->speed_y = 28;
    b->pointer_speed = 6;
    state.pointer_x = 500;
    state.pointer_y = 16000;
    queries_sent = true;
    last_query_id = 0;
    reports_sent_count = 0;
    places_count = 0;

    mouse_values_t left = {.move_x = -611};
    CHECK(process_mouse_position(&state, &left) == LEFT,
          "the production path did not choose the B monitor 2 seam");
    CHECK(reports_sent_count == 1 && reports_sent[0].x == 0 &&
              reports_sent[0].y == 0,
          "the crossing movement reached Windows before the source check");
    CHECK(state.windows_part_pixel[1][0] == 0,
          "the withheld report advanced Windows' part-pixel");
    CHECK(apply_helper_cursor_position(&state, 1, 2, MIN_SCREEN_COORD, 16000,
                                       last_query_id),
          "the source answer at the seam was refused");
    mouse_crossing_task(&state, 1);
    CHECK(state.active_output == 0 && state.config.output[0].screen_index == 1,
          "the same-monitor source answer silently cancelled the crossing");
    CHECK(places_count == 1 && places[0].output == 0 && places[0].screen == 1,
          "the crossing did not place the cursor on A's main monitor");
    queries_sent = false;
}

/* Touching B monitor 2's outer right edge, then sliding back left, must not
   trust an estimate that reaches the A seam while Windows still reports the
   cursor inside monitor 2. The v1.27 log answers "screen=2 x=5258" immediately
   before an A placement. Re-anchor there; cross only once a later push reaches
   the seam. */
static void test_right_edge_then_left_slide_does_not_cross_before_the_seam(void) {
    device_t state = the_desk();
    output_t *b = &state.config.output[1];
    b->speed_x = 16;
    b->speed_y = 28;
    b->pointer_speed = 10;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 16000;
    queries_sent = true;
    last_query_id = 0;
    reports_sent_count = 0;
    places_count = 0;

    mouse_values_t right = {.move_x = 8};
    CHECK(process_mouse_position(&state, &right) == NONE,
          "the right-edge push crossed something");
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC,
          "touching B monitor 2's right edge did not ask which screen it was on");
    const uint8_t right_query = last_query_id;
    CHECK(apply_helper_cursor_position(&state, 1, 2, MAX_SCREEN_COORD, 16000,
                                       right_query),
          "the right-edge same-monitor answer was refused");
    mouse_crossing_task(&state, 1);

    state.pointer_x = MIN_SCREEN_COORD;
    last_query_id = 0;
    mouse_values_t left = {.move_x = -8};
    CHECK(process_mouse_position(&state, &left) == LEFT,
          "the push past the estimated seam did not ask the source helper");
    const uint8_t early_query = last_query_id;
    CHECK(apply_helper_cursor_position(&state, 1, 2, 5258, 16000, last_query_id),
          "the helper position inside B monitor 2 was refused");
    mouse_crossing_task(&state, 1);

    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2,
          "a same-monitor answer inside the seam switched to A early");
    CHECK(state.pointer_x == 5258 && state.pointer_y == 16000,
          "the same-monitor answer did not replace the drifting estimate");
    CHECK(places_count == 0,
          "an early seam estimate still placed the cursor on A");

    state.pointer_x = MIN_SCREEN_COORD;
    last_query_id = 0;
    left.move_x = -8;
    CHECK(process_mouse_position(&state, &left) == LEFT,
          "a later seam push did not ask the source helper again");
    CHECK(last_query_id != 0 && last_query_id != early_query,
          "the later seam push reused the already-answered query");
    CHECK(apply_helper_cursor_position(&state, 1, 2, MIN_SCREEN_COORD, 16000,
                                       last_query_id),
          "the source at the left seam was refused");
    mouse_crossing_task(&state, 1);
    CHECK(state.active_output == 0 && state.config.output[0].screen_index == 1 &&
              places_count == 1,
          "the confirmed left seam crossed anywhere other than A's main screen");
    queries_sent = false;
}

static void test_withheld_windows_crossing_falls_back_when_source_query_unavailable(void) {
    device_t state = the_desk();
    output_t *b = &state.config.output[1];
    b->speed_x = 16;
    b->speed_y = 28;
    state.pointer_x = MIN_SCREEN_COORD;
    state.pointer_y = 16000;
    queries_sent = false;
    reports_sent_count = 0;
    places_count = 0;

    mouse_values_t left = {.move_x = -300};
    CHECK(process_mouse_position(&state, &left) == LEFT,
          "the unavailable source query changed the chosen crossing");
    CHECK(reports_sent_count == 1 && reports_sent[0].x == 0 &&
              reports_sent[0].y == 0,
          "the crossing movement reached Windows before the unavailable query");
    CHECK(state.active_output == 0 && state.config.output[0].screen_index == 1,
          "an unavailable source query stalled the withheld crossing");
    CHECK(places_count == 1 && places[0].output == 0 && places[0].screen == 1,
          "the fallback did not place the cursor on A's main monitor");
}

/* A trimmed seam can make the uncovered part of a Windows secondary edge fall
   back to the computer's monitor chain. That path also queries the source
   before switching, so the crossing report must not move Windows onto the
   adjacent monitor first. Once the helper confirms the source monitor, the
   chain switch places the cursor on the destination monitor's facing edge. */
static void test_trimmed_windows_chain_back_queries_before_movement(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MIN_SCREEN_COORD;
    state.pointer_y = 18000;
    state.windows_part_pixel[1][0] = 17;
    queries_sent = true;
    last_query_id = 0;
    reports_sent_count = 0;
    places_count = 0;

    mouse_values_t left = {.move_x = -8, .wheel = 1, .pan = -1, .buttons = 1};
    CHECK(process_mouse_position(&state, &left) == LEFT,
          "a small push below the trimmed seam did not choose the monitor-chain crossing");
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2,
          "the monitor-chain crossing switched before the helper answered");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
              state.cursor_crossing.kind == CURSOR_CROSSING_CHAIN_REANCHOR &&
              last_query_id != 0,
          "the monitor-chain crossing did not query the source first");
    CHECK(reports_sent_count == 1 && reports_sent[0].x == 0 &&
              reports_sent[0].y == 0 && reports_sent[0].wheel == 1 &&
              reports_sent[0].pan == -1 && reports_sent[0].buttons == 1,
          "the monitor-chain crossing reached Windows before the source check");
    CHECK(state.pointer_x == MIN_SCREEN_COORD && state.pointer_y == 18000,
          "the unreported monitor-chain movement changed the board's estimate");
    CHECK(state.windows_part_pixel[1][0] == 17,
          "the withheld monitor-chain report advanced Windows' part-pixel");

    CHECK(apply_helper_cursor_position(&state, 1, 2, MIN_SCREEN_COORD, 18000,
                                       last_query_id),
          "the source-monitor answer was refused");
    mouse_crossing_task(&state, 1);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 1 &&
              !state.relative_mouse,
          "the confirmed monitor-chain crossing did not return to B's main monitor");
    CHECK(places_count == 1 && places[0].output == 1 && places[0].screen == 1 &&
              places[0].chain == DH_DIRECTION_RIGHT &&
              places[0].border == DH_DIRECTION_RIGHT,
          "the monitor-chain crossing did not place Windows on B's main monitor");
    queries_sent = false;
}

/* Motion suppression is for the chain-back fallback of a trimmed output seam.
   An ordinary forward Windows chain crossing still needs its report to move
   the OS cursor onto the next monitor before the confirming source query. */
static void test_windows_chain_forward_keeps_its_crossing_report(void) {
    device_t state = the_desk();
    output_t *b = &state.config.output[1];
    b->screen_count = 3;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 16000;
    queries_sent = true;
    last_query_id = 0;
    reports_sent_count = 0;

    mouse_values_t right = {.move_x = 8};
    CHECK(process_mouse_position(&state, &right) == RIGHT,
          "a forward push did not choose the Windows monitor-chain crossing");
    CHECK(reports_sent_count == 1 && reports_sent[0].x > 0,
          "a normal forward Windows chain crossing withheld its crossing report");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
              state.cursor_crossing.kind == CURSOR_CROSSING_CHAIN_REANCHOR &&
              last_query_id != 0,
          "a normal forward Windows chain crossing did not confirm its source");
    queries_sent = false;
}

/* Any movement makes a screen sync answer stale, even if the pointer comes
   back to the exact spot before the answer arrives: the question was about a
   push that is over. */
static void test_a_screen_sync_answer_after_moving_away_and_back_is_stale(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 18000;
    queries_sent = true;
    last_query_id = 0;
    places_count = 0;
    const int queries_before = queries_sent_count;

    mouse_values_t right = {.move_x = 20};
    CHECK(update_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    const uint8_t sync_query = last_query_id;
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC && sync_query != 0,
          "a right push at the outer edge did not ask which screen the cursor is on");

    mouse_values_t left = {.move_x = -20};
    CHECK(update_mouse_position(&state, &left) == NONE,
          "the move off the edge crossed something");
    CHECK(state.pointer_x < MAX_SCREEN_COORD, "the move off the edge did not move the pointer");
    mouse_values_t back = {.move_x = 20};
    CHECK(update_mouse_position(&state, &back) == NONE,
          "the move back to the edge crossed something");
    CHECK(state.pointer_x == MAX_SCREEN_COORD && state.pointer_y == 18000,
          "the move back did not return the pointer to the queried spot");

    (void)apply_helper_cursor_position(&state, 1, 1, MAX_SCREEN_COORD, 0, sync_query);
    CHECK(state.config.output[1].screen_index == 2,
          "an answer after moving away and back rewound the screen");
    CHECK(state.pointer_x == MAX_SCREEN_COORD && state.pointer_y == 18000,
          "an answer after moving away and back rewound the pointer");
    mouse_crossing_task(&state, 0);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2 &&
              state.relative_mouse && state.pointer_y == 18000,
          "an answer after moving away and back replayed the old push");
    mouse_values_t outward = {.move_x = 20};
    CHECK(process_mouse_position(&state, &outward) == NONE &&
              queries_sent_count == queries_before + 2,
          "returning after leaving the edge suppressed the new push's screen sync");
    queries_sent = false;
}

/* An answer naming a screen the output does not have is not applied and
   leaves no replay owed: the question stays waiting for a real answer. */
static void test_an_invalid_screen_answer_does_not_leave_a_replay_owed(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 18000;
    queries_sent = true;
    last_query_id = 0;

    mouse_values_t right = {.move_x = 20};
    CHECK(update_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    const uint8_t sync_query = last_query_id;
    CHECK(!apply_helper_cursor_position(&state, 1, 9, MAX_SCREEN_COORD, 0, sync_query),
          "an answer naming a nonexistent screen was accepted");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
              state.config.output[1].screen_index == 2 &&
              state.pointer_x == MAX_SCREEN_COORD && state.pointer_y == 18000,
          "an invalid screen answer left the screen sync changed");

    mouse_values_t away = {.move_x = -20};
    CHECK(update_mouse_position(&state, &away) == NONE,
          "a report after an invalid answer crossed something");
    CHECK(away.move_x == -20 && state.pointer_x < MAX_SCREEN_COORD,
          "an invalid answer held motion as if a replay were owed");
    queries_sent = false;
}

/* Slightly diagonal reports while holding the edge are still that push when
   the cross-axis motion is clamped: they must not starve the screen sync by
   replacing its question on every report. */
static void test_a_slightly_diagonal_held_push_at_a_corner_stays_fresh(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = MIN_SCREEN_COORD;
    queries_sent = true;
    last_query_id = 0;

    mouse_values_t right = {.move_x = 20};
    CHECK(update_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    const uint8_t sync_query = last_query_id;
    mouse_values_t diagonal = {.move_x = 20, .move_y = -1};
    CHECK(update_mouse_position(&state, &diagonal) == NONE,
          "a slightly diagonal held push crossed something");
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
              state.cursor_crossing.query_id == sync_query &&
              state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
              state.cursor_crossing.target_position == MIN_SCREEN_COORD,
          "a slightly diagonal held push made the screen sync stale");

    CHECK(apply_helper_cursor_position(&state, 1, 1, MAX_SCREEN_COORD, 0, sync_query),
          "the answer while holding a slightly diagonal push was refused");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_REANCHORED,
          "the answer did not leave the screen sync ready to replay");
    queries_sent = false;
}

/* A screen sync that answers with the same screen has nothing to replay:
   motion continues at once instead of being held until the next task tick. */
static void test_a_cancelled_screen_sync_does_not_hold_motion(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 18000;
    queries_sent = true;
    last_query_id = 0;

    mouse_values_t right = {.move_x = 20};
    CHECK(update_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    const uint8_t sync_query = last_query_id;
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC && sync_query != 0,
          "a right push at the outer edge did not ask which screen the cursor is on");
    CHECK(apply_helper_cursor_position(&state, 1, 2, MAX_SCREEN_COORD, 18000, sync_query),
          "the same-screen answer at the queried edge was refused");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_CANCELLED,
          "the same-screen answer did not cancel the screen sync");

    mouse_values_t away = {.move_x = -20};
    CHECK(update_mouse_position(&state, &away) == NONE,
          "moving away from a cancelled screen sync crossed something");
    CHECK(away.move_x == -20 && state.pointer_x < MAX_SCREEN_COORD,
          "a cancelled screen sync held motion");
    queries_sent = false;
}

/* The real logs contain a burst of screen-sync queries while the user keeps
   pushing against the same outer edge and moves along it. Once the helper has
   confirmed that this edge is still on the current screen, holding that edge
   is the same push: do not ask again until the pointer leaves it and returns
   for a new push. */
static void test_a_confirmed_outer_edge_does_not_repeat_screen_sync_queries(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 18000;
    queries_sent = true;
    last_query_id = 0;
    const int queries_before = queries_sent_count;

    mouse_values_t right = {.move_x = 20};
    CHECK(process_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    const uint8_t first_query = last_query_id;
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
              first_query != 0 && queries_sent_count == queries_before + 1,
          "the first right push at the outer edge did not ask once");
    CHECK(apply_helper_cursor_position(&state, 1, 2, MAX_SCREEN_COORD, 18000, first_query),
          "the same-screen answer at the outer edge was refused");
    mouse_crossing_task(&state, 0);

    for (int i = 0; i < 6; i++) {
        mouse_values_t held = {.move_x = 20, .move_y = -10};
        CHECK(process_mouse_position(&state, &held) == NONE,
              "holding the confirmed outer edge crossed something");
    }
    CHECK(state.pointer_x == MAX_SCREEN_COORD && state.pointer_y < 18000,
          "the held edge push did not remain clamped at the edge and move along it");
    CHECK(queries_sent_count == queries_before + 1,
          "holding the confirmed outer edge repeated the screen-sync query");

    mouse_values_t inward = {.move_x = -20};
    CHECK(process_mouse_position(&state, &inward) == NONE,
          "moving inward from the confirmed outer edge crossed something");
    CHECK(state.pointer_x < MAX_SCREEN_COORD,
          "moving inward from the confirmed outer edge did not leave it");
    for (int i = 0; i < 4 && queries_sent_count == queries_before + 1; i++) {
        mouse_values_t again = {.move_x = 20};
        CHECK(process_mouse_position(&state, &again) == NONE,
              "returning to the outer edge crossed something");
    }
    CHECK(queries_sent_count == queries_before + 2,
          "a new push after leaving and returning to the outer edge did not ask again");
    queries_sent = false;
}

/* If the user moves along a clamped outer edge while its first screen-sync
   answer is still out, the answer's old along-edge coordinate is stale. The
   screen fact is still useful, though: the edge contact never broke, so the
   next outward report must not start a same-edge query storm. */
static void test_an_edge_contact_that_survives_a_stale_answer_does_not_ask_again(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 18000;
    queries_sent = true;
    last_query_id = 0;
    const int queries_before = queries_sent_count;

    mouse_values_t right = {.move_x = 20};
    CHECK(process_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    const uint8_t sync_query = last_query_id;
    mouse_values_t along = {.move_y = -10};
    CHECK(process_mouse_position(&state, &along) == NONE && state.pointer_x == MAX_SCREEN_COORD,
          "moving along the queried outer edge did not keep the contact clamped");
    const int16_t current_y = state.pointer_y;
    CHECK(queries_sent_count == queries_before + 1 && sync_query != 0,
          "moving along the queried outer edge issued another query before its answer");

    CHECK(apply_helper_cursor_position(&state, 1, 2, MAX_SCREEN_COORD, 18000, sync_query),
          "the stale same-screen answer was not consumed");
    CHECK(state.pointer_y == current_y,
          "the stale same-screen answer rewound the along-edge coordinate");
    mouse_crossing_task(&state, 0);

    mouse_values_t outward = {.move_x = 20};
    CHECK(process_mouse_position(&state, &outward) == NONE,
          "the outward report after a stale same-screen answer crossed something");
    CHECK(queries_sent_count == queries_before + 1,
          "an unbroken edge contact issued another query after a stale same-screen answer");
    queries_sent = false;
}

/* A stale screen sync still waiting cannot resolve the new push that made it
   stale: a push at another unanswerable edge asks its own question. */
static void test_a_new_push_replaces_a_stale_screen_sync_question(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 18000;
    queries_sent = true;
    last_query_id = 0;

    mouse_values_t right = {.move_x = 20};
    CHECK(update_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    const uint8_t first_query = last_query_id;
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC && first_query != 0,
          "a right push at the outer edge did not ask which screen the cursor is on");

    mouse_values_t left = {.move_x = -20};
    CHECK(update_mouse_position(&state, &left) == NONE, "the move off the edge crossed");
    CHECK(state.cursor_crossing.target_position != 18000,
          "the move off the edge left the screen sync fresh");

    mouse_values_t up = {.move_y = -20};
    uint8_t second_query = first_query;
    for (int i = 0; i < 80 && second_query == first_query; i++) {
        (void)update_mouse_position(&state, &up);
        if (state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
            state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC)
            second_query = state.cursor_crossing.query_id;
    }
    CHECK(second_query != first_query,
          "a new unanswerable push did not replace the stale screen sync question");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
              state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
              state.cursor_crossing.direction == TOP &&
              state.cursor_crossing.target_position == (uint16_t)state.pointer_x,
          "the replacement question is not waiting fresh at the top edge");
    queries_sent = false;
}

/* A clamped push on the other axis is a new push, not a continuation of the
   one the screen sync asked about: the late answer for the old push is stale. */
static void test_a_clamped_push_across_the_sync_axis_makes_the_screen_sync_stale(void) {
    device_t state = trimmed_desk();
    /* No TOP seam anywhere on B: the upward push must not replace the stale
       question with a fresh one, so this exercises the stale rejection. */
    state.config.output[1].border_direction_2 = DH_DIRECTION_NONE;
    state.config.output[1].seam_ranges[1] = (dh_seam_range_t){0, DH_DIRECTION_NONE, 0, 0};
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = MIN_SCREEN_COORD;
    queries_sent = true;
    last_query_id = 0;

    mouse_values_t right = {.move_x = 20};
    CHECK(update_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    const uint8_t sync_query = last_query_id;
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC && sync_query != 0,
          "a right push at the outer edge did not ask which screen the cursor is on");

    mouse_values_t up = {.move_y = -20};
    CHECK(update_mouse_position(&state, &up) == NONE,
          "a clamped upward push at the top-right corner crossed something");
    CHECK(state.pointer_x == MAX_SCREEN_COORD && state.pointer_y == MIN_SCREEN_COORD,
          "the clamped upward push moved the pointer");
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
              state.cursor_crossing.query_id == sync_query &&
              state.cursor_crossing.phase == CURSOR_CROSSING_WAITING,
          "the clamped push replaced or resolved the stale question instead of marking it stale");

    (void)apply_helper_cursor_position(&state, 1, 1, MAX_SCREEN_COORD, 0, sync_query);
    CHECK(state.config.output[1].screen_index == 2,
          "a late answer rewound the screen after a new clamped push");
    CHECK(state.pointer_x == MAX_SCREEN_COORD && state.pointer_y == MIN_SCREEN_COORD,
          "a late answer moved the pointer after a new clamped push");
    mouse_crossing_task(&state, 0);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2,
          "a late answer replayed the old push after a new clamped push");
    queries_sent = false;
}

/* Holding the queried push outward is still the same push: clamped repeats
   do not make the answer stale, and the answer keeps the user's height. */
static void test_a_continued_push_does_not_make_the_screen_sync_stale(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 18000;
    queries_sent = true;
    last_query_id = 0;

    mouse_values_t right = {.move_x = 20};
    CHECK(update_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    const uint8_t sync_query = last_query_id;
    mouse_values_t again = {.move_x = 20};
    CHECK(update_mouse_position(&state, &again) == NONE,
          "holding the outward push crossed something");

    CHECK(apply_helper_cursor_position(&state, 1, 1, MAX_SCREEN_COORD, 0, sync_query),
          "the answer while holding the push was refused as stale");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_REANCHORED &&
              state.config.output[1].screen_index == 1,
          "the answer did not leave the screen sync ready to replay");
    mouse_crossing_task(&state, 0);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2 &&
              state.relative_mouse,
          "the completed crossing did not land on B's second screen");
    queries_sent = false;
}

/* Once a screen sync answer moves the pointer, no report may move again
   before mouse_crossing_task has made the crossing the answer asked for:
   that crossing replays the old push from the answered position. */
static void test_the_pointer_is_held_between_a_screen_sync_answer_and_completion(void) {
    device_t state = trimmed_desk();
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 18000;
    queries_sent = true;
    last_query_id = 0;
    places_count = 0;

    mouse_values_t right = {.move_x = 20};
    CHECK(update_mouse_position(&state, &right) == NONE,
          "a right push at B's second screen outer edge crossed something");
    const uint8_t sync_query = last_query_id;
    CHECK(state.cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC && sync_query != 0,
          "a right push at the outer edge did not ask which screen the cursor is on");
    CHECK(apply_helper_cursor_position(&state, 1, 1, MAX_SCREEN_COORD, 0, sync_query),
          "the answer at the queried edge was refused");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_REANCHORED &&
              state.config.output[1].screen_index == 1,
          "the answer did not leave the screen sync ready to replay");
    CHECK(!apply_helper_cursor_position(&state, 1, 2, 0, 0, 0),
          "an uncorrelated placement refresh was accepted into the screen sync");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_REANCHORED &&
              state.config.output[1].screen_index == 1 && state.pointer_y == 0,
          "an uncorrelated placement refresh disturbed the screen sync replay");

    mouse_values_t away = {.move_x = -20};
    CHECK(update_mouse_position(&state, &away) == NONE,
          "a report between the answer and its completion crossed something");
    CHECK(away.move_x == 0 && away.move_y == 0,
          "a report between the answer and its completion was not held");
    CHECK(state.cursor_crossing.phase == CURSOR_CROSSING_REANCHORED &&
              state.config.output[1].screen_index == 1 &&
              state.pointer_x == MAX_SCREEN_COORD && state.pointer_y == 0,
          "a report between the answer and its completion disturbed the answered position");

    mouse_crossing_task(&state, 0);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2 &&
              state.relative_mouse,
          "completion did not replay the push from the answered screen");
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

/* A refusal arrives on the helper's board. When the mouse is on the other
   board, that board relays one inter-board packet and the mouse board performs
   the same Walk as a local refusal (#324). */
static void test_refusal_relayed_from_the_peer_walks_the_mouse_board(void) {
    device_t state = the_desk();
    state.active_output = 0;
    state.config.output[0].screen_index = 1;
    state.config.output[1].border_screen = 2;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = 16000;
    global_state = state;
    reports_sent_count = 0;

    do_screen_switch(&state, RIGHT);
    CHECK(state.active_output == 1 && state.config.output[1].screen_index == 2 &&
              state.relative_mouse && places_count == 1,
          "peer-refusal setup did not enter Windows screen 2");
    reports_sent_count = 0;
    cursor_trace_test_clear();

    uart_packet_t refused = {
        .type = CURSOR_REFUSED_MSG,
        .data = {1, DH_PLACE_REFUSED_SECURE_DESKTOP},
    };
    handle_cursor_refused_msg(&refused, &state);
    mouse_crossing_task(&state, 1);

    CHECK(reports_sent_count > 0 && reports_sent[0].mode == ABSOLUTE &&
              reports_sent_active_output[0] == 1,
          "relayed refusal did not Walk on the mouse board");
    CHECK(test_cursor_trace_event_count == 1 &&
              test_cursor_trace_events[0].event == DH_CURSOR_TRACE_REFUSED &&
              test_cursor_trace_events[0].transition ==
                  DH_CURSOR_TRACE_REFUSAL_WALKED,
          "relayed refusal was not traced as a Walk");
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
    test_a_stale_screen_sync_answer_does_not_rewind_the_pointer();
    test_a_screen_sync_answer_after_moving_along_the_edge_is_stale();
    test_reaching_the_edge_asks_once_even_when_the_report_moved();
    test_a_diagonal_push_along_an_edge_asks_when_idle();
    test_process_report_delivers_before_switching_and_clears_active();
    test_windows_output_crossing_queries_before_moving_to_the_main_monitor();
    test_windows_secondary_seam_queries_before_subthreshold_motion();
    test_windows_secondary_perpendicular_seam_keeps_jump_threshold();
    test_withheld_windows_crossing_accepts_a_source_answer_at_the_seam();
    test_right_edge_then_left_slide_does_not_cross_before_the_seam();
    test_withheld_windows_crossing_falls_back_when_source_query_unavailable();
    test_trimmed_windows_chain_back_queries_before_movement();
    test_windows_chain_forward_keeps_its_crossing_report();
    test_a_screen_sync_answer_after_moving_away_and_back_is_stale();
    test_the_pointer_is_held_between_a_screen_sync_answer_and_completion();
    test_a_cancelled_screen_sync_does_not_hold_motion();
    test_a_confirmed_outer_edge_does_not_repeat_screen_sync_queries();
    test_an_edge_contact_that_survives_a_stale_answer_does_not_ask_again();
    test_an_invalid_screen_answer_does_not_leave_a_replay_owed();
    test_a_new_push_replaces_a_stale_screen_sync_question();
    test_a_clamped_push_across_the_sync_axis_makes_the_screen_sync_stale();
    test_a_continued_push_does_not_make_the_screen_sync_stale();
    test_a_slightly_diagonal_held_push_at_a_corner_stays_fresh();
    test_refusal_relayed_from_the_peer_walks_the_mouse_board();
    if (failures) return 1;
    puts("cursor_position_test: all checks passed");
    return 0;
}
