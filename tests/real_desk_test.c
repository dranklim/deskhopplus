/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The desk the crossing reports came from, run without the hardware.
 *
 * Every number below was fitted from that desk's own helper log (b-log.txt,
 * whose first 30666 lines are A-log.txt): the helper enumerates the monitors
 * with EnumDisplayMonitors, so `cursor placement … position=N` paired with
 * `cursor placement applied x=… y=…` is the desk's real geometry:
 *
 *   screen 1: 2048 x 1152 at (0, 0)          border=4 placements -> x 20..2034, y 0
 *   screen 2: 1920 x 1200 at (2048, -1396)   border=1 placements -> x 2048, y -1396..-227
 *
 * The second monitor hangs wholly above the main one (no shared rows), its
 * left edge is the seam the user slides off, and the same log shows what
 * Windows does with the cursor when that happens: the answer after every slip
 * names screen 1 with a small y — "screen=1 x=58620 y=1486", "x=60989 y=4048",
 * "x=65247 y=2921" — i.e. the main monitor's top-right corner.
 *
 * That is what this file replays: the board's own decision code
 * (do_screen_switch, apply_helper_cursor_position, mouse_crossing_task), the
 * helper's own placement maths (dh_place_target) and the helper's own answer
 * maths (position_body), against those rectangles. `--table` prints where a
 * slide lands for every height, so a seam segment can be changed and judged
 * without flashing a board.
 */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "main.h"
#include "dh_place.h"
#include "dh_screen_geometry.h"

/* mouse.h drags in the flash hardware headers, which the tests do not have. */
void do_screen_switch(device_t *, int);

device_t global_state;
static int failures;

/* ---- what the desk is ---------------------------------------------------- */

#define DESK_MAIN_W 2048
#define DESK_MAIN_H 1152
#define DESK_SECOND_W 1920
#define DESK_SECOND_H 1200
#define DESK_SECOND_X 2048
#define DESK_SECOND_Y (-1396)

static const dh_display_rect desk_rects[2] = {
    {0, 0, DESK_MAIN_W, DESK_MAIN_H},
    {DESK_SECOND_X, DESK_SECOND_Y, DESK_SECOND_W, DESK_SECOND_H},
};
static const size_t desk_primary = 0; /* MonitorFromPoint(0,0) is the main screen */

/* The seam the user configured: the left edge of B's screen 2, from the top of
   the edge down to `end` (they had 0..32000 at the time of the report, with the
   other side of the seam still 0..65535). */
#define DESK_SEAM_START 0
#define DESK_SEAM_END 32000

/* And what the sim says the two sides should both be: the seam is a map from
   one side's segment onto the other's, so a 0..32000 on one side against a
   0..65535 on the other stretches every height the seam carries by 2.048x.
   32768 is half way up the edge — the top half is the seam, the bottom half is
   this computer's own screen. */
#define DESK_SEAM_HALF 32768

/* ---- the board's stubs --------------------------------------------------- */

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

/* ---- the desk's Windows -------------------------------------------------- */

static int cursor_px, cursor_py;

/* The helper's own answer maths: position_body() in cursor_placement.cpp. */
static uint16_t normalized(int value, int start, int size) {
    if (size <= 1) return 0;
    int offset = value - start;
    if (offset < 0) offset = 0;
    if (offset > size - 1) offset = size - 1;
    return (uint16_t)((offset * 65535 + (size - 1) / 2) / (size - 1));
}

static int screen_of_cursor(void) {
    for (int i = 0; i < 2; i++)
        if (cursor_px >= desk_rects[i].x && cursor_px < desk_rects[i].x + desk_rects[i].width &&
            cursor_py >= desk_rects[i].y && cursor_py < desk_rects[i].y + desk_rects[i].height)
            return i;
    return -1;
}

/* What Windows does with the cursor when a relative report walks it off the
   second monitor's left edge: the log's answers say the main monitor, near its
   top-right corner (the part of it closest to the edge the cursor left). */
static void windows_slip_onto_main(void) {
    cursor_px = DESK_MAIN_W - 1;
    cursor_py = DESK_MAIN_H / 20;
}

/* One round of the helper's side: answer the query the board has out, and apply
   any placement it asked for, with the helper's own dh_place_target(). */
static int served_places;

static bool serve_the_helper(device_t *state, uint8_t output) {
    bool did_work = false;

    if (last_query_id != 0 && state->cursor_crossing.phase == CURSOR_CROSSING_WAITING) {
        const int which = screen_of_cursor();
        if (which >= 0) {
            const uint8_t query_id = last_query_id;
            last_query_id = 0;
            const dh_display_rect *r = &desk_rects[which];
            const uint16_t nx = normalized(cursor_px, r->x, r->width);
            const uint16_t ny = normalized(cursor_py, r->y, r->height);
            /* channel_lifecycle_position() maps the helper's 0..65535 answer
               onto the board's 0..32767 pointer units before applying it. */
            const int16_t bx = (int16_t)(((uint32_t)nx * MAX_SCREEN_COORD + 32767u) /
                                         DH_SEAM_POSITION_MAX);
            const int16_t by = (int16_t)(((uint32_t)ny * MAX_SCREEN_COORD + 32767u) /
                                         DH_SEAM_POSITION_MAX);
            printf("    helper answers: screen=%d x=%u y=%u (board %d,%d pixel %d,%d)\n",
                   which + 1, nx, ny, bx, by, cursor_px, cursor_py);
            (void)apply_helper_cursor_position(state, output, (uint8_t)(which + 1), bx, by,
                                               query_id);
            did_work = true;
        }
    }
    while (served_places < places_count && served_places < 8) {
        const placement_t p = places[served_places++];
        dh_place request = {p.screen, p.chain, p.border, p.position};
        dh_place_point point = {0};
        if (dh_place_target(&request, desk_rects, 2, desk_primary, &point)) {
            cursor_px = point.x;
            cursor_py = point.y;
            printf("    helper places: output %c screen=%u border=%u position=%u -> pixel %d,%d\n",
                   p.output ? 'B' : 'A', p.screen, p.border, p.position, cursor_px, cursor_py);
        }
        did_work = true;
    }
    return did_work;
}

/* ---- the board's configuration on that desk ------------------------------ */

static device_t desk(uint16_t seam_end, uint16_t a_seam_end, uint8_t mode) {
    device_t state = {0};
    state.active_output = 1;   /* B: the machine with the second monitor */
    state.relative_mouse = true; /* Windows, on a screen past the main one */
    state.config.jump_threshold = 300;
    state.config.seam_slip_mode = mode;

    output_t *b = &state.config.output[1];
    b->number = 1;
    b->os = WINDOWS;
    b->screen_count = 2;
    b->screen_index = 2;
    b->chain_direction = DH_DIRECTION_RIGHT; /* the log's placements say chain=2 */
    b->border_direction = DH_DIRECTION_LEFT;
    b->border_screen = 2;
    b->border_target_screen = 1;
    b->pointer_speed = 10;
    b->monitor_size[0] = (dh_monitor_size_t){DESK_MAIN_W, DESK_MAIN_H};
    b->monitor_size[1] = (dh_monitor_size_t){DESK_SECOND_W, DESK_SECOND_H};
    b->monitor_offset[1] = DESK_SECOND_Y;
    b->seam_ranges[0] = (dh_seam_range_t){2, DH_DIRECTION_LEFT, DESK_SEAM_START, seam_end};

    output_t *a = &state.config.output[0];
    a->number = 0;
    a->os = WINDOWS;
    a->screen_count = 2;
    a->screen_index = 1;
    a->chain_direction = DH_DIRECTION_LEFT;
    a->border_direction = DH_DIRECTION_RIGHT;
    a->border_screen = 1;
    a->border_target_screen = 1;
    a->monitor_size[0] = (dh_monitor_size_t){DESK_MAIN_W, DESK_MAIN_H};
    a->monitor_size[1] = (dh_monitor_size_t){DESK_SECOND_W, DESK_SECOND_H};
    a->monitor_offset[1] = DESK_SECOND_Y;
    a->seam_ranges[0] = (dh_seam_range_t){1, DH_DIRECTION_RIGHT, DESK_SEAM_START, a_seam_end};
    return state;
}

/* ---- the gesture --------------------------------------------------------- */

struct landing {
    int output, screen;      /* where the cursor ends up */
    int px, py;              /* and where on that screen, in the desk's pixels */
    bool crossed;
};

/* The user's own move: the cursor is on B's second screen, at `height` of that
   edge, and they slide left off it. `windows_slips` chooses what the helper
   finds when it answers: the main screen after Windows dropped the relative
   cursor there, or the second screen when the screens share no row and the
   relative push stopped at the edge it was already on. */
static struct landing slide_left_off_screen_two_from(uint16_t seam_end, uint16_t a_seam_end,
                                                     uint8_t mode, int height, bool print,
                                                     bool windows_slips, bool known_geometry) {
    device_t state = desk(seam_end, a_seam_end, mode);
    if (!known_geometry) {
        state.config.output[0].monitor_size[0] = (dh_monitor_size_t){0, 0};
        state.config.output[0].monitor_size[1] = (dh_monitor_size_t){0, 0};
        state.config.output[1].monitor_size[0] = (dh_monitor_size_t){0, 0};
        state.config.output[1].monitor_size[1] = (dh_monitor_size_t){0, 0};
        state.config.output[0].monitor_offset[1] = 0;
        state.config.output[1].monitor_offset[1] = 0;
    }
    state.pointer_x = 0;
    state.pointer_y = (int16_t)height;

    cursor_px = DESK_SECOND_X;
    cursor_py = DESK_SECOND_Y + height * (DESK_SECOND_H - 1) / MAX_SCREEN_COORD;
    printf("  slide left off B screen 2 at height %d (pixel %d,%d)\n", height, cursor_px,
           cursor_py);

    queries_sent = true;
    places_count = 0;
    served_places = 0;
    last_query_id = 0;
    do_screen_switch(&state, LEFT);
    if (print) printf("    board: crossing phase=%d, active=%d, screen=%d\n",
                      (int)state.cursor_crossing.phase, state.active_output,
                      state.config.output[1].screen_index);

    /* When the relative push could slip onto the main monitor, Windows has
       already put the cursor on its top-right by the time the helper answers
       (the log's own answers). When the screens share no row, the cursor
       stayed on the second screen at the edge it was pushed against. */
    if (windows_slips && state.cursor_crossing.phase == CURSOR_CROSSING_WAITING)
        windows_slip_onto_main();

    for (int round = 0; round < 8; round++) {
        if (print)
            printf("    round %d: phase=%d active=%d B.screen=%d pointer=(%d,%d)\n", round,
                   (int)state.cursor_crossing.phase, state.active_output,
                   state.config.output[1].screen_index, state.pointer_x, state.pointer_y);
        const bool served = serve_the_helper(&state, state.active_output ? 1 : 0);
        mouse_crossing_task(&state, 0);
        if (!served)
            break;
    }
    queries_sent = false;

    const int which = screen_of_cursor();
    struct landing out = {state.active_output, state.config.output[state.active_output].screen_index,
                          cursor_px, cursor_py,
                          state.active_output != 1};
    if (print)
        printf("    -> lands on output %c screen %d at pixel %d,%d (%s)\n", out.output ? 'B' : 'A',
               out.screen, out.px, out.py, which < 0 ? "off every monitor" : "on a monitor");
    return out;
}

static struct landing slide_left_off_screen_two(uint16_t seam_end, uint16_t a_seam_end,
                                                uint8_t mode, int height, bool print) {
    return slide_left_off_screen_two_from(seam_end, a_seam_end, mode, height, print, true, true);
}

/* ---- what the desk asked for --------------------------------------------- */

/* Sliding off the part of the edge the seam covers is leaving B through its
   seam: the crossing arrives on A's main screen at the height the hand was at.
   Both sides of the seam are the same segment here, so the height carries over
   one for one — the arrival row is the hand's own row on a 1152-high screen.
   It is the same in all three height settings: this is the seam's own map, not
   the slip's. */
static void the_upper_part_of_the_edge_crosses_to_a(void) {
    const uint8_t modes[] = {DH_SLIP_MODE_MIRROR, DH_SLIP_MODE_LEVEL, DH_SLIP_MODE_SCALE};
    for (int m = 0; m < 3; m++) {
        for (int height = 0; height <= 15000; height += 2500) {
            const struct landing landed = slide_left_off_screen_two(
                DESK_SEAM_HALF, DESK_SEAM_HALF, modes[m], height, false);
            const int wanted = height * (DESK_MAIN_H - 1) / MAX_SCREEN_COORD;
            if (landed.output != 0 || landed.screen != 1 || landed.px != DESK_MAIN_W - 1 ||
                landed.py < wanted - 8 || landed.py > wanted + 8)
                fprintf(stderr,
                        "FAIL: height %d of the edge did not land on A's main screen at that "
                        "height in slip mode %d (wanted row %d; got output %c screen %d pixel "
                        "%d,%d)\n",
                        height, modes[m], wanted, landed.output ? 'B' : 'A', landed.screen,
                        landed.px, landed.py),
                    failures++;
        }
    }
}

/* Below the segment there is no seam: the user is sliding off onto B's own main
   screen, and the cursor belongs in its upper part — screen 2 hangs wholly
   above screen 1, so the two edges that face each other are 2's bottom and 1's
   top, and the distance scales. Not the corner Windows chose, not the top row
   for the whole lower half. */
static void the_lower_part_of_the_edge_stays_on_b(void) {
    struct {
        int height, low_row, high_row;
    } cases[] = {
        {MAX_SCREEN_COORD, 0, 4},      /* the very bottom row: the top row of screen 1 */
        {24000, 200, 340},             /* a quarter up from the bottom: 301 rows down */
        {18000, 505, 560},             /* 45% of the way down: 531 rows down */
    };
    for (int i = 0; i < 3; i++) {
        const struct landing landed = slide_left_off_screen_two(
            DESK_SEAM_HALF, DESK_SEAM_HALF, DH_SLIP_MODE_MIRROR, cases[i].height, i == 2);
        if (landed.output != 1 || landed.screen != 1)
            fprintf(stderr, "FAIL: height %d of the edge did not stay on B's own main screen "
                            "(output %c screen %d)\n",
                    cases[i].height, landed.output ? 'B' : 'A', landed.screen),
                failures++;
        if (landed.py < cases[i].low_row || landed.py > cases[i].high_row)
            fprintf(stderr, "FAIL: height %d of B's screen 2 landed at row %d of B's main screen, "
                            "not in rows %d..%d\n",
                    cases[i].height, landed.py, cases[i].low_row, cases[i].high_row),
                failures++;
    }
}

/* The other two height settings the page offers, on the same desk.
 *
 * LEVEL is the row the OS kept: the two screens share not one row, so every
 * height of the edge lands on the top row — the collapse the mirror exists to
 * fix. It is still offered because most desks hang level, and then it is the
 * exact thing an OS-level row means.
 *
 * SCALE carries the whole edge of one screen onto the whole edge of the other
 * the same way up, so the lower part of the edge lands low on the main screen
 * instead of high: 18000 of 32767 is row 632 of 1151.
 */
static void the_other_two_height_settings(void) {
    const int heights[] = {18000, 24000, MAX_SCREEN_COORD};
    for (int i = 0; i < 3; i++) {
        const struct landing level = slide_left_off_screen_two(
            DESK_SEAM_HALF, DESK_SEAM_HALF, DH_SLIP_MODE_LEVEL, heights[i], false);
        if (level.output != 1 || level.screen != 1 || level.py != 0)
            fprintf(stderr, "FAIL: the row the OS kept did not collapse height %d onto row 0 "
                            "(output %c screen %d pixel %d,%d)\n",
                    heights[i], level.output ? 'B' : 'A', level.screen, level.px, level.py),
                failures++;

        const struct landing scaled = slide_left_off_screen_two(
            DESK_SEAM_HALF, DESK_SEAM_HALF, DH_SLIP_MODE_SCALE, heights[i], i == 1);
        const int wanted = heights[i] * (DESK_MAIN_H - 1) / MAX_SCREEN_COORD;
        if (scaled.output != 1 || scaled.screen != 1 || scaled.py < wanted - 8 ||
            scaled.py > wanted + 8)
            fprintf(stderr, "FAIL: the scaled setting put height %d of the edge at row %d of the "
                            "main screen, not row %d\n",
                    heights[i], scaled.py, wanted),
                failures++;
    }
}

/* The edge of the segment itself. A seam is in field units (0..65535) and the
   board's pointer is in 0..32767, so the two do not divide evenly: height 16383
   reaches field 32766 (inside the segment, whose end is inclusive), and the very
   next height, 16384, reaches 32769 — past it. So a segment of 0..32768 is the
   top half of the edge to the unit, and sliding over that line is what tells a
   user their segment is the right way round. */
static void the_segment_edge_decides(void) {
    struct {
        int height;
        int output; /* 0 = A, 1 = B */
    } cases[] = {{16383, 0}, {16384, 1}, {16385, 1}, {16000, 0}, {17000, 1}};
    for (int i = 0; i < 5; i++) {
        const struct landing landed = slide_left_off_screen_two(
            DESK_SEAM_HALF, DESK_SEAM_HALF, DH_SLIP_MODE_MIRROR, cases[i].height, i == 1);
        if (landed.output != cases[i].output)
            fprintf(stderr, "FAIL: height %d of the edge landed on output %c, not %c — the "
                            "segment's end is 32768 of 65535\n",
                    cases[i].height, landed.output ? 'B' : 'A', cases[i].output ? 'B' : 'A'),
                failures++;
    }
}

/* The user's own numbers, as they had them configured: B's segment 0..32000
   against A's 0..65535. The seam is a map from one side's segment onto the
   other's, so every height the seam carries is stretched — the sim says so out
   loud rather than quietly reporting a height the user never asked for. */
static void the_two_sides_of_a_seam_must_be_the_same_segment(void) {
    const int height = 15000;
    const struct landing stretched = slide_left_off_screen_two(
        DESK_SEAM_END, 65535, DH_SLIP_MODE_MIRROR, height, true);
    const int wanted = height * (DESK_MAIN_H - 1) / MAX_SCREEN_COORD;
    if (stretched.output != 0 || stretched.screen != 1)
        fprintf(stderr, "FAIL: the stretch case did not cross to A's main screen\n"), failures++;
    if (stretched.py <= wanted + 8)
        fprintf(stderr, "FAIL: a 0..32000 seam against a 0..65535 one no longer stretches the "
                        "height (row %d, hand row %d) — the note to the user is wrong\n",
                stretched.py, wanted),
            failures++;
}

/* A main screen's right edge is the seam onto B's second screen; the helper
   places the cursor there even though B's two screens share no rows. */
static void a_main_right_reaches_b_screen_two(void) {
    device_t state = desk(DESK_SEAM_HALF, DESK_SEAM_HALF, DH_SLIP_MODE_MIRROR);
    state.active_output = 0;
    state.relative_mouse = false;
    state.config.output[0].screen_index = 1;
    state.pointer_y = 16000;
    cursor_px = DESK_MAIN_W - 1;
    cursor_py = DESK_MAIN_H / 2;
    queries_sent = true;
    places_count = 0;
    served_places = 0;
    last_query_id = 0;

    do_screen_switch(&state, RIGHT);
    for (int round = 0; round < 8; round++) {
        const bool served = serve_the_helper(&state, state.active_output ? 1 : 0);
        mouse_crossing_task(&state, 0);
        if (!served) break;
    }
    queries_sent = false;

    if (state.active_output != 1 || state.config.output[1].screen_index != 2)
        fprintf(stderr, "FAIL: A main right did not select B's second screen (active %d, B screen %d)\n",
                state.active_output, state.config.output[1].screen_index), failures++;
    if (places_count != 1 || places[0].output != 1 || places[0].screen != 2 ||
        places[0].chain != DH_DIRECTION_RIGHT || places[0].border != DH_DIRECTION_LEFT)
        fprintf(stderr, "FAIL: A main right did not place the cursor on B's second screen\n"),
            failures++;
    if (screen_of_cursor() != 1 || cursor_px != DESK_SECOND_X)
        fprintf(stderr, "FAIL: A main right left the Windows cursor on screen %d at %d,%d\n",
                screen_of_cursor() + 1, cursor_px, cursor_py), failures++;
}

/* B's main screen to its second screen is a monitor-chain crossing. The
   second screen hangs wholly above the main one, so a relative report cannot
   move the Windows cursor across; the helper has to place it. */
static void b_main_right_reaches_b_screen_two(void) {
    device_t state = desk(DESK_SEAM_HALF, DESK_SEAM_HALF, DH_SLIP_MODE_MIRROR);
    state.active_output = 1;
    state.relative_mouse = false;
    state.config.output[1].screen_index = 1;
    state.pointer_x = MAX_SCREEN_COORD;
    state.pointer_y = MAX_SCREEN_COORD / 2;
    cursor_px = DESK_MAIN_W - 1;
    cursor_py = DESK_MAIN_H / 2;
    queries_sent = true;
    places_count = 0;
    served_places = 0;
    last_query_id = 0;

    do_screen_switch(&state, RIGHT);
    for (int round = 0; round < 8; round++) {
        const bool served = serve_the_helper(&state, state.active_output ? 1 : 0);
        mouse_crossing_task(&state, 0);
        if (!served) break;
    }
    queries_sent = false;

    if (state.config.output[1].screen_index != 2)
        fprintf(stderr, "FAIL: B main right did not advance to B screen 2 (got %d)\n",
                state.config.output[1].screen_index), failures++;
    if (places_count != 1 || places[0].output != 1 || places[0].screen != 2 ||
        places[0].chain != DH_DIRECTION_RIGHT || places[0].border != DH_DIRECTION_LEFT)
        fprintf(stderr, "FAIL: B main right did not ask the helper to place the cursor on screen 2\n"),
            failures++;
    if (screen_of_cursor() != 1 || cursor_px != DESK_SECOND_X)
        fprintf(stderr, "FAIL: B main right left the Windows cursor on screen %d at %d,%d\n",
                screen_of_cursor() + 1, cursor_px, cursor_py), failures++;
}

/* When the second screen hangs wholly above the main one, Windows cannot walk
   the relative cursor from one to the other with a left push: the cursor stops
   on the second screen's left edge. The lower part of the edge belongs to B's
   own main screen, so the board must take the chain back itself and place the
   cursor on B's main right edge, spread out — not wait for a slip Windows
   cannot make. */
static void the_lower_part_returns_to_b_when_windows_cannot_slip(void) {
    struct {
        int height, low_row, high_row;
    } cases[] = {
        {MAX_SCREEN_COORD, 0, 4},
        {24000, 200, 340},
        {18000, 505, 560},
    };
    for (int i = 0; i < 3; i++) {
        const struct landing landed = slide_left_off_screen_two_from(
            DESK_SEAM_HALF, DESK_SEAM_HALF, DH_SLIP_MODE_MIRROR, cases[i].height, i == 2, false,
            true);
        if (landed.output != 1 || landed.screen != 1)
            fprintf(stderr, "FAIL: height %d of the edge, with the cursor still on screen 2, "
                            "did not land on B's main screen (output %c screen %d)\n",
                    cases[i].height, landed.output ? 'B' : 'A', landed.screen),
                failures++;
        if (landed.py < cases[i].low_row || landed.py > cases[i].high_row)
            fprintf(stderr, "FAIL: height %d of the edge, with the cursor still on screen 2, "
                            "landed at row %d of B's main screen, not in rows %d..%d\n",
                    cases[i].height, landed.py, cases[i].low_row, cases[i].high_row),
                failures++;
    }
}

/* The per-screen sizes and offsets can be left unset. The board cannot prove
   the rows are apart then, but the chain back still needs to arrive on B's main
   screen spread over its height, the same way the forward crossing does. */
static void the_lower_part_spreads_without_saved_screen_sizes(void) {
    const int heights[] = {MAX_SCREEN_COORD, 24000, 18000};
    for (int i = 0; i < 3; i++) {
        const struct landing landed = slide_left_off_screen_two_from(
            DESK_SEAM_HALF, DESK_SEAM_HALF, DH_SLIP_MODE_MIRROR, heights[i], i == 1, false,
            false);
        const int wanted = heights[i] * (DESK_MAIN_H - 1) / MAX_SCREEN_COORD;
        if (landed.output != 1 || landed.screen != 1)
            fprintf(stderr, "FAIL: height %d without saved screen sizes did not land on B's "
                            "main screen (output %c screen %d)\n",
                    heights[i], landed.output ? 'B' : 'A', landed.screen),
                failures++;
        if (landed.py < wanted - 8 || landed.py > wanted + 8)
            fprintf(stderr, "FAIL: height %d without saved screen sizes landed at row %d of B's "
                            "main screen, not near row %d\n",
                    heights[i], landed.py, wanted),
                failures++;
    }
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "--table") == 0) {
        /* Both sides of the seam, or the default pair; and which height setting. */
        const uint16_t b_end = argc > 2 ? (uint16_t)atoi(argv[2]) : DESK_SEAM_HALF;
        const uint16_t a_end = argc > 3 ? (uint16_t)atoi(argv[3]) : b_end;
        const uint8_t mode = argc > 4 ? (uint8_t)atoi(argv[4]) : DH_SLIP_MODE_MIRROR;
        printf("B's screen 2 left edge, scene by scene (B's segment 0..%u, A's 0..%u, slip mode "
               "%u):\n", b_end, a_end, mode);
        for (int height = 0; height <= MAX_SCREEN_COORD; height += 2048) {
            const struct landing landed = slide_left_off_screen_two(b_end, a_end, mode, height, true);
            (void)landed;
        }
        return failures ? 1 : 0;
    }

    the_upper_part_of_the_edge_crosses_to_a();
    the_lower_part_of_the_edge_stays_on_b();
    the_lower_part_returns_to_b_when_windows_cannot_slip();
    the_lower_part_spreads_without_saved_screen_sizes();
    the_other_two_height_settings();
    the_segment_edge_decides();
    the_two_sides_of_a_seam_must_be_the_same_segment();
    a_main_right_reaches_b_screen_two();
    b_main_right_reaches_b_screen_two();
    if (failures) return 1;
    puts("real_desk_test: all checks passed");
    return 0;
}
