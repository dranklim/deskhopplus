/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/* Cursor crossing owner: movement, helper readback and switching completion.
 * Hardware adapters provide the lock, clock, channel and output effects.
 * Core 1 drives movement/completion; core 0 publishes readback under the lock.
 */
#include "dh_screen_geometry.h"
#include "main.h"
#include "dh_place.h"
#include <math.h>
#include <stdint.h>

/* macOS push: was 5 pushes of 10 counts; one push of 2 counts crossed every
   time on hardware, slow hand too, two monitors (#319). 1 count not tried. */
#define MACOS_WALK_COUNTS 2

/* Counts in a walk's one push. Windows: two pixels' worth (at a low pointer
   speed, many). Windows keeps the part-pixel of the last relative report, up
   to a pixel the other way, so one pixel's worth can move it none (#318).
   The push shows as a jump on the new monitor. */
static int walk_push(const output_t *output) {
    if (output->os != WINDOWS)
        return MACOS_WALK_COUNTS;
    const int32_t two_pixels = dh_windows_counts_for_pixels(2, output->pointer_speed);
    return two_pixels > 2 ? two_pixels : 2;
}

static bool position_is_at_pending_edge(const device_t *state, int16_t x, int16_t y) {
    const cursor_crossing_t *crossing = &state->cursor_crossing;
    int threshold = crossing->kind == CURSOR_CROSSING_CHAIN_REANCHOR
                        ? 0 : state->config.jump_threshold;
    /* With Windows' maths saved (#312), the helper's answer can be one count
       short of the edge: at speeds 10 and 14 on hardware it stayed exactly
       that far, so every 1-count push re-asked and was cancelled. The push
       that closes the gap is already sent, so within one count's pixels of
       the edge is at it (#321). */
    if (crossing->kind == CURSOR_CROSSING_SOURCE_REANCHOR) {
        const output_t *output = &state->config.output[crossing->output];
        const int32_t pixels =
            dh_screen_pixels(output, dh_direction_is_vertical((dh_direction_t)crossing->direction),
                           output->screen_index);
        const int one_count = pixels ? (int)((MAX_SCREEN_COORD + pixels) / pixels *
                                             dh_windows_pixels_per_count(output->pointer_speed))
                                     : 0;
        if (one_count > threshold)
            threshold = one_count;
    }
    switch (crossing->direction) {
        case LEFT: return x <= MIN_SCREEN_COORD + threshold;
        case RIGHT: return x >= MAX_SCREEN_COORD - threshold;
        case TOP: return y <= MIN_SCREEN_COORD + threshold;
        case BOTTOM: return y >= MAX_SCREEN_COORD - threshold;
        default: return false;
    }
}

static bool position_confirms_pending_placement(const device_t *state, int16_t x, int16_t y) {
    const cursor_crossing_t *crossing = &state->cursor_crossing;
    const int expected_along = (int)(
        ((uint32_t)crossing->target_position * MAX_SCREEN_COORD +
         DH_SEAM_POSITION_MAX / 2) / DH_SEAM_POSITION_MAX);
    const int actual_along = dh_direction_is_vertical((dh_direction_t)crossing->direction)
                                 ? x
                                 : y;
    if (actual_along < expected_along - 2 || actual_along > expected_along + 2)
        return false;
    const int threshold = state->config.jump_threshold;
    switch (crossing->direction) {
        case LEFT: return x >= MAX_SCREEN_COORD - threshold;
        case RIGHT: return x <= MIN_SCREEN_COORD + threshold;
        case TOP: return y >= MAX_SCREEN_COORD - threshold;
        case BOTTOM: return y <= MIN_SCREEN_COORD + threshold;
        default: return false;
    }
}

/* A screen sync keeps the pointer coordinate along the queried edge in
   target_position; this value marks a question whose pointer has moved since
   it was asked, even if it came back to the same spot before the answer. */
#define CURSOR_SYNC_STALE_POSITION UINT16_MAX

static bool position_is_on_screen_edge(int16_t x, int16_t y, uint8_t direction) {
    switch (direction) {
        case LEFT: return x == MIN_SCREEN_COORD;
        case RIGHT: return x == MAX_SCREEN_COORD;
        case TOP: return y == MIN_SCREEN_COORD;
        case BOTTOM: return y == MAX_SCREEN_COORD;
        default: return false;
    }
}

/* Is the pointer still at the position a screen sync asked about? The push
   that asked was clamped to that edge (it crossed nothing, so no overshoot was
   kept), and the question was asked about that edge at that height. If the
   pointer has moved along the edge, left it, or moved at all since, the user
   has moved on and a late answer describes a moment that is over. */
static bool position_is_at_the_queried_edge(const cursor_crossing_t *crossing, int16_t x,
                                            int16_t y) {
    if (crossing->target_position == CURSOR_SYNC_STALE_POSITION)
        return false;
    const bool vertical = dh_direction_is_vertical((dh_direction_t)crossing->direction);
    if ((uint16_t)(vertical ? x : y) != crossing->target_position)
        return false;
    return position_is_on_screen_edge(x, y, crossing->direction);
}

static void forget_screen_sync_confirmation_locked(device_t *state) {
    state->screen_sync_confirmation =
        (cursor_screen_sync_confirmation_t){.direction = DH_DIRECTION_NONE};
}

static void clear_output_arrival_guard(device_t *state) {
    state->output_arrival_guard = DH_DIRECTION_NONE;
    state->output_arrival_screen = 0;
    state->output_arrival_reverse = 0;
}

static void remember_screen_sync_confirmation_locked(device_t *state, uint8_t output,
                                                     uint8_t direction, uint8_t screen) {
    state->screen_sync_confirmation = (cursor_screen_sync_confirmation_t){
        .output = output,
        .direction = direction,
        .screen = screen,
    };
}

static void forget_screen_sync_confirmation_if_left_locked(device_t *state) {
    const cursor_screen_sync_confirmation_t *confirmation =
        &state->screen_sync_confirmation;
    if (confirmation->direction != DH_DIRECTION_NONE &&
        !position_is_on_screen_edge(state->pointer_x, state->pointer_y,
                                    confirmation->direction))
        forget_screen_sync_confirmation_locked(state);
}

static bool screen_sync_edge_is_confirmed(const device_t *state, uint8_t direction) {
    const cursor_screen_sync_confirmation_t *confirmation =
        &state->screen_sync_confirmation;
    const output_t *output = &state->config.output[state->active_output];
    return confirmation->output == state->active_output &&
           confirmation->direction == direction &&
           confirmation->screen == output->screen_index &&
           output->os == WINDOWS && output->screen_index > 1 &&
           channel_output_helper_present(state->active_output) &&
           position_is_on_screen_edge(state->pointer_x, state->pointer_y, direction);
}

/* Is this a position on the edge of its screen that faces away from the way
   the cursor was travelling — where a cursor sits when the OS has just handed
   it to a screen of the same computer further back? */
static bool position_is_on_the_far_edge(const cursor_crossing_t *crossing, int16_t x,
                                       int16_t y, int threshold) {
    switch (crossing->direction) {
        case LEFT: return x >= MAX_SCREEN_COORD - threshold;
        case RIGHT: return x <= MIN_SCREEN_COORD + threshold;
        case TOP: return y >= MAX_SCREEN_COORD - threshold;
        case BOTTOM: return y <= MIN_SCREEN_COORD + threshold;
        default: return false;
    }
}

static bool select_cursor_screen(device_t *state, uint8_t output, uint8_t screen) {
    if (output > OUTPUT_B || output != state->active_output || screen == 0 ||
        screen > state->config.output[output].screen_count)
        return false;
    if (state->config.output[output].screen_index != screen) {
        state->chain_place_pending = DH_DIRECTION_NONE;
        forget_screen_sync_confirmation_locked(state);
    }
    state->config.output[output].screen_index = screen;
    const uint8_t os = state->config.output[output].os;
    state->relative_mouse = os == WINDOWS && screen > 1;
    return true;
}

/* The caller holds the crossing lock. A placement belongs to the output the
   cursor just arrived on; any newer placement or crossing retires the answer
   still owed by an older one (#324). Keep its target metadata so a late
   refusal can still explain what it would have done. */
static void clear_placement_requests_locked(device_t *state) {
    for (uint8_t output = 0; output < NUM_SCREENS; output++) {
        cursor_placement_pending_t *pending = &state->cursor_placement_pending[output];
        if (pending->refusal_pending)
            cursor_trace_event(state, DH_CURSOR_TRACE_REFUSED, pending->reason, output,
                               pending->screen, pending->travel,
                               DH_CURSOR_TRACE_REFUSAL_STALE);
        pending->outstanding = false;
        pending->refusal_pending = false;
        pending->reason = 0;
    }
}

static void remember_placement_locked(device_t *state, uint8_t output, uint8_t screen,
                                      uint8_t border, bool q0_readback) {
    const uint8_t readbacks =
        output < NUM_SCREENS
            ? state->cursor_placement_pending[output].readbacks_to_ignore
            : 0;
    clear_placement_requests_locked(state);
    if (output >= NUM_SCREENS)
        return;
    state->cursor_placement_pending[output] = (cursor_placement_pending_t){
        .outstanding = true,
        .screen = screen,
        .travel = (uint8_t)dh_opposite_direction((dh_direction_t)border),
        .q0_readback = q0_readback,
        .readbacks_to_ignore = readbacks,
    };
}

static void request_placement_locked(device_t *state, uint8_t output, uint8_t screen,
                                     uint8_t chain, uint8_t border, uint16_t position) {
    remember_placement_locked(state, output, screen, border, true);
    channel_place_cursor(output, screen, chain, border, position);
}

static bool request_correlated_placement_locked(device_t *state, uint8_t output,
                                                uint8_t screen, uint8_t chain,
                                                uint8_t border, uint16_t position,
                                                uint8_t query_id) {
    remember_placement_locked(state, output, screen, border, false);
    const bool requested = channel_place_cursor_correlated(
        output, screen, chain, border, position, query_id);
    if (!requested)
        clear_placement_requests_locked(state);
    return requested;
}

/* A peer board's absolute mouse report moves this board's pointer. Take the
   crossing lock and mark a waiting screen-sync question stale when the pointer
   actually moved, so away-and-back peer movement cannot make its late answer
   look fresh. */
void cursor_set_pointer_from_peer(device_t *state, int16_t x, int16_t y) {
    cursor_crossing_enter();
    const bool moved = state->pointer_x != x || state->pointer_y != y;
    state->pointer_x = x;
    state->pointer_y = y;
    forget_screen_sync_confirmation_if_left_locked(state);
    if (moved && state->cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC) {
        if (state->cursor_crossing.phase == CURSOR_CROSSING_WAITING) {
            state->cursor_crossing.target_position = CURSOR_SYNC_STALE_POSITION;
            if (!position_is_on_screen_edge(x, y, state->cursor_crossing.direction))
                state->cursor_crossing.queried_edge_left = true;
        } else if (state->cursor_crossing.phase == CURSOR_CROSSING_REANCHORED)
            state->cursor_crossing.phase = CURSOR_CROSSING_CANCELLED;
    }
    cursor_crossing_exit();
}

bool apply_helper_cursor_position(device_t *state, uint8_t output, uint8_t screen,
                                  int16_t x, int16_t y, uint8_t query_id) {
    if (output > OUTPUT_B)
        return false;
    /* Serialize with an in-flight movement report on the other core: the
       report computes from the pointer and may switch screens, so the answer
       takes effect either before the report starts or after it finishes. */
    for (;;) {
        cursor_crossing_enter();
        if (!state->mouse_report_active)
            break;
        cursor_crossing_exit();
        sleep_us(1);
    }
    cursor_placement_pending_t *pending = &state->cursor_placement_pending[output];
    if (query_id == 0 && pending->readbacks_to_ignore > 0) {
        /* The helper answered the post-placement readback before a refused
           placement could be processed, or after its Walk. Either position is
           stale and must not replace the entry point the Walk preserved. */
        pending->readbacks_to_ignore--;
        cursor_crossing_exit();
        return false;
    }
    cursor_crossing_t *crossing = &state->cursor_crossing;
    const cursor_crossing_phase_t phase = crossing->phase;
    if ((phase == CURSOR_CROSSING_WAITING &&
         (query_id == 0 || crossing->output != output || crossing->query_id != query_id)) ||
        (query_id != 0 && phase != CURSOR_CROSSING_WAITING) ||
        (query_id == 0 && phase != CURSOR_CROSSING_IDLE)) {
        cursor_crossing_exit();
        return false;
    }
    if (query_id != 0 && crossing->kind == CURSOR_CROSSING_MACOS_PLACEMENT &&
        (screen != crossing->target_screen ||
         !position_confirms_pending_placement(state, x, y))) {
        cursor_crossing_exit();
        return false;
    }
    /* The screen sync: a push at an edge that answers nothing asked which
       screen the cursor is really on. Believe the answer — screen and position,
       nothing placed — and leave the crossing to be made from where the cursor
       actually is: `mouse_crossing_task` finishes this one through
       `cross_screen`, which re-reads the transition with the screen corrected.
       A push that still answers nothing after the correction changes nothing at
       all, so the same report does not ask twice. */
    if (crossing->kind == CURSOR_CROSSING_SCREEN_SYNC) {
        if (query_id == 0) {
            cursor_crossing_exit();
            return false;
        }
        if (!position_is_at_the_queried_edge(crossing, state->pointer_x, state->pointer_y)) {
            /* The user has already moved off the edge or along it: a late
               answer must not rewind the pointer to where Windows dropped the
               cursor or replay the old push from a screen the cursor is not
               on. The screen fact can still suppress repeats when the edge
               contact never broke; only the stale along-edge coordinate is
               discarded. */
            const uint8_t direction = crossing->direction;
            const bool contact_continues =
                !crossing->queried_edge_left &&
                state->active_output == output &&
                screen == state->config.output[output].screen_index &&
                position_is_on_screen_edge(state->pointer_x, state->pointer_y,
                                           direction);
            *crossing = (cursor_crossing_t){.phase = CURSOR_CROSSING_IDLE};
            if (contact_continues)
                remember_screen_sync_confirmation_locked(state, output, direction, screen);
            cursor_crossing_exit();
            cursor_trace_event(state, DH_CURSOR_TRACE_CANCEL, query_id, x, y, direction,
                               DH_MOUSE_TRANSITION_NONE);
            return true;
        }
        const uint8_t before = state->config.output[output].screen_index;
        const bool moved = screen != before;
        if (!select_cursor_screen(state, output, screen)) {
            cursor_crossing_exit();
            return false;
        }
        state->pointer_x = x;
        state->pointer_y = y;
        crossing->phase = moved ? CURSOR_CROSSING_REANCHORED : CURSOR_CROSSING_CANCELLED;
        if (!moved)
            remember_screen_sync_confirmation_locked(state, output, crossing->direction,
                                                     screen);
        cursor_crossing_exit();
        cursor_trace_event(state, DH_CURSOR_TRACE_RESPONSE, query_id, x, y, crossing->direction,
                           DH_MOUSE_TRANSITION_NONE);
        return true;
    }
    /* q=0 is the immediate readback of a placement whose target screen was
       already selected by firmware. At an internal seam, continued fast
       motion (or an asynchronous OS observation) can report the neighbouring
       screen before this uncorrelated readback arrives. Accepting that screen
       rewinds screen_index and makes the next chain crossing start from the
       wrong monitor (#28). Correlated re-anchor queries remain authoritative
       because their purpose is to repair a relative-source estimate. */
    if (query_id == 0 && screen != state->config.output[output].screen_index) {
        cursor_crossing_exit();
        return false;
    }
    /* A deferred Windows chain placement: the helper has put the cursor on
       the far screen (or told us where it really is) and answered the query
       that followed the PLACE. Take the answer as the estimate, in the pixel
       the helper placed when its size is known (#323), and release motion. */
    if (crossing->kind == CURSOR_CROSSING_CHAIN_PLACEMENT) {
        if (!select_cursor_screen(state, output, screen)) {
            cursor_crossing_exit();
            return false;
        }
        state->pointer_x = x;
        state->pointer_y = y;
        if (screen == crossing->target_screen) {
            const bool vertical_travel =
                dh_direction_is_vertical((dh_direction_t)crossing->direction);
            const int32_t span =
                dh_screen_pixels(&state->config.output[output], !vertical_travel, screen);
            if (span > 0) {
                const int32_t px = dh_place_along(crossing->target_position, span);
                const int16_t units = (int16_t)(
                    (px * (MAX_SCREEN_COORD + 1) + span - 1) / span);
                if (vertical_travel)
                    state->pointer_x = units;
                else
                    state->pointer_y = units;
            }
        }
        forget_screen_sync_confirmation_if_left_locked(state);
        crossing->phase = CURSOR_CROSSING_REANCHORED;
        const uint8_t direction = crossing->direction;
        cursor_crossing_exit();
        cursor_trace_event(state, DH_CURSOR_TRACE_RESPONSE, query_id, x, y, direction,
                           DH_MOUSE_TRANSITION_NONE);
        return true;
    }
    /* A screen of this same computer has taken the cursor: in Windows a
       relative cursor is moved by counts, and the second monitor's left edge
       can sit right next to the main monitor's top-right corner, so pushing
       the cursor off the second one lands it somewhere inside the main one —
       the board is never told. A helper log from that desk shows it plainly:
       every arrival on the second screen is followed half a second later by an
       answer of "screen 1" with the cursor near that screen's right edge.
       The board's own pointer reached the seam of the screen the query was
       asked about, so this is the OS slipping out from under a relative
       estimate, not the user leaving that screen. Put the OS cursor back on
       the edge the board's pointer is at — the helper is there to place it —
       and let the crossing finish from the screen it started on. Without that
       placement the board would hold a screen the OS is not on.
       Only where a seam segment covers the height the pointer is at: a player
       who slides off below their seam wants that computer's own screen, and
       the answer saying "screen 1" is then the truth to follow.
       The answer's own along coordinate is where the OS dropped the cursor on
       that other screen — near a corner, always — not where the user was: the
       board's pointer carries it, so the crossing arrives at that height
       instead of the top of the target screen.
       An absolute screen keeps the far-edge rule: there the OS cursor is
       placed, not nudged, so a mismatch is more likely a real screen change. */
    const uint8_t screen_before = state->config.output[output].screen_index;
    const bool was_relative = state->relative_mouse;
    const dh_mouse_coordinates_t pointer_before = {.x = state->pointer_x,
                                                   .y = state->pointer_y};
    if (crossing->phase == CURSOR_CROSSING_WAITING && crossing->output == output &&
        crossing->kind == CURSOR_CROSSING_SOURCE_REANCHOR &&
        screen != state->config.output[output].screen_index) {
        const uint8_t slip_direction = crossing->direction;
        const output_t *source = &state->config.output[output];
        const dh_mouse_coordinates_t edge = dh_mouse_edge_coordinates(
            (dh_direction_t)slip_direction,
            (dh_mouse_coordinates_t){.x = state->pointer_x, .y = state->pointer_y},
            MIN_SCREEN_COORD, MAX_SCREEN_COORD);
        const int along = dh_mouse_along_seam((dh_direction_t)slip_direction, edge);
        const uint16_t position = (uint16_t)(
            ((uint32_t)along * DH_SEAM_POSITION_MAX + MAX_SCREEN_COORD / 2) /
            MAX_SCREEN_COORD);
        dh_seam_hit_t hit;
        const bool under_a_seam =
            dh_seam_cross(source->seam_ranges, slip_direction, source->screen_index,
                          position, &hit);
        const bool relative_slip = state->relative_mouse &&
                                   channel_output_helper_present((uint8_t)(1 - output)) &&
                                   under_a_seam;
        /* A relative screen outside its seam is the user sliding off onto this
           computer's own main screen, and the answer saying so is the truth to
           follow: the slip is placed at the edge and height the user was at.
           The far-edge rule belongs to an absolute screen, or to a height the
           seam covers — there the OS cursor is put back on the seam so the
           crossing can finish. */
        const bool far_edge_slip =
            (!state->relative_mouse || under_a_seam) &&
            position_is_on_the_far_edge(crossing, x, y, state->config.jump_threshold);
        if (relative_slip || far_edge_slip) {
            if (relative_slip)
                request_placement_locked(state, output, source->screen_index,
                                         source->chain_direction, slip_direction, position);
            state->pointer_x = (int16_t)edge.x;
            state->pointer_y = (int16_t)edge.y;
            crossing->phase = CURSOR_CROSSING_REANCHORED;
            cursor_crossing_exit();
            cursor_trace_event(state, DH_CURSOR_TRACE_RESPONSE, query_id, x, y, slip_direction,
                               DH_MOUSE_TRANSITION_OUTPUT);
            return true;
        }
    }
    if (!select_cursor_screen(state, output, screen)) {
        cursor_crossing_exit();
        return false;
    }
    state->pointer_x = x;
    state->pointer_y = y;
    const uint8_t direction = crossing->direction;
    /* A slip onto another screen of this computer where no seam segment covers
       the height the user is at: the user is not leaving through a seam, they
       are sliding off onto this computer's own screen and want it there. The
       answer says which screen that is, and that screen is the truth — but the
       place Windows dropped the cursor in is the corner closest to the edge the
       user slid off, and the user is left staring at a cursor in that corner.
       Put the OS cursor on the edge of the screen that took it which faces the
       screen it slipped off, at the height the user's pointer is at. */
    if (was_relative && screen != screen_before && channel_output_helper_present(output)) {
        const bool seam_vertical = dh_direction_is_vertical((dh_direction_t)direction);
        const output_t *slipped_from = &state->config.output[output];
        /* The height the OS keeps across the screens of one computer is
           measured from the screens' own edges (#313): a second monitor hung
           above the main one puts the lower half of its edge on the upper part
           of the main screen's, not on the same row of board units. */
        const int kept = dh_screen_slip_keep(slipped_from, screen_before, screen, seam_vertical,
                                             seam_vertical ? pointer_before.x : pointer_before.y,
                                             state->config.seam_slip_mode);
        const uint16_t position = (uint16_t)(
            ((uint32_t)kept * DH_SEAM_POSITION_MAX + MAX_SCREEN_COORD / 2) /
            MAX_SCREEN_COORD);
        request_placement_locked(state, output, screen, slipped_from->chain_direction,
                                 (uint8_t)dh_opposite_direction((dh_direction_t)direction),
                                 position);
        /* The estimate follows the placement exactly: the pixel the helper put
           the cursor on, and the edge it is on. */
        const int16_t placed = (int16_t)(
            ((uint32_t)position * MAX_SCREEN_COORD + 32767u) / DH_SEAM_POSITION_MAX);
        const uint8_t border = (uint8_t)dh_opposite_direction((dh_direction_t)direction);
        if (seam_vertical) { /* the cursor travels up or down: the edge is on y */
            state->pointer_y = border == TOP ? MIN_SCREEN_COORD : MAX_SCREEN_COORD;
            state->pointer_x = placed;
        } else { /* left or right: the edge is on x, the height on y */
            state->pointer_x = border == LEFT ? MIN_SCREEN_COORD : MAX_SCREEN_COORD;
            state->pointer_y = placed;
        }
    }
    forget_screen_sync_confirmation_if_left_locked(state);
    if (crossing->phase == CURSOR_CROSSING_WAITING && crossing->output == output) {
        if (crossing->kind == CURSOR_CROSSING_MACOS_PLACEMENT ||
            ((crossing->kind == CURSOR_CROSSING_SOURCE_REANCHOR ||
              (crossing->kind == CURSOR_CROSSING_CHAIN_REANCHOR &&
               screen == crossing->target_screen)) &&
             position_is_at_pending_edge(state, x, y))) {
            crossing->phase = CURSOR_CROSSING_REANCHORED;
        } else {
            /* Core 1 owns the metadata and performs the full clear. Core 0
               publishes only the terminal result of this query. */
            crossing->phase = CURSOR_CROSSING_CANCELLED;
        }
    }
    cursor_crossing_exit();
    cursor_trace_event(state, DH_CURSOR_TRACE_RESPONSE, query_id, x, y, direction,
                       DH_MOUSE_TRANSITION_OUTPUT);
    return true;
}

void cursor_placement_forget_readbacks(device_t *state) {
    cursor_crossing_enter();
    for (uint8_t output = 0; output < NUM_SCREENS; output++)
        state->cursor_placement_pending[output].readbacks_to_ignore = 0;
    forget_screen_sync_confirmation_locked(state);
    cursor_crossing_exit();
}

/* Map the coordinate along the seam between the two legacy output ranges.
   With the seam switch on, the same distance down the screen in pixels takes
   over (#29): the ranges were how a user said "these two heights" by hand, and
   the per-screen sizes say it already. Either size unset, the ranges stay. */
static int16_t map_output_seam_coordinate(int pointer, int screen_from, int screen_to,
                                          bool crossing_vertical, device_t *state) {
    output_t *from = &state->config.output[screen_from];
    output_t *to   = &state->config.output[screen_to];
    if (state->config.seam_pixel_aligned) {
        int32_t kept;
        /* Left/right of each other: the seam is vertical and the coordinate
           that has to line up is y, so the screens' heights are what is
           compared. Above/below: the widths. */
        if (dh_seam_pixels_keep(from, from->screen_index, to, to->screen_index,
                                !crossing_vertical, pointer, &kept))
            return (int16_t)kept;
    }
    return (int16_t)dh_seam_map_coordinate(pointer, from->border.start, from->border.end,
                                           to->border.start, to->border.end);
}

static void switch_to_another_pc(
    device_t *state, output_t *output, int output_to, int direction) {
    uint8_t *mouse_park_pos = &state->config.output[state->active_output].mouse_park_pos;
    const bool vertical = dh_direction_is_vertical((dh_direction_t)direction);
    const dh_mouse_coordinates_t pointer = {.x = state->pointer_x, .y = state->pointer_y};
    const dh_mouse_coordinates_t hidden = dh_mouse_hidden_coordinates(
        (dh_direction_t)direction,
        *mouse_park_pos,
        pointer,
        MIN_SCREEN_COORD,
        MAX_SCREEN_COORD);
    mouse_report_t hidden_pointer = {
        .x = (int16_t)hidden.x,
        .y = (int16_t)hidden.y,
    };

    /* A park is an absolute report, and on a Windows second monitor the board
       drives the cursor with relative ones precisely because Windows folds an
       absolute report onto its main monitor. Sent there, the park does not put
       the cursor out of the way on the screen the board thinks it is on: it
       throws it onto the main monitor, where the next re-anchor answer finds
       it at that monitor's far edge and the crossing is cancelled — the cursor
       a user who slid off the second monitor sees is on the first. Leave the
       cursor where the user left it; the helper places it on the way back. */
    if (!state->relative_mouse)
        output_mouse_report(&hidden_pointer, state);
    set_active_output(state, output_to);
    forget_screen_sync_confirmation_locked(state);
    /* Relative mode belongs to the screen arrived on, not the one left. */
    (void)select_cursor_screen(state, (uint8_t)output_to,
                               (uint8_t)state->config.output[output_to].screen_index);
    const dh_mouse_coordinates_t entry = dh_mouse_entry_coordinates(
        (dh_direction_t)direction,
        pointer,
        MIN_SCREEN_COORD,
        MAX_SCREEN_COORD);
    state->pointer_x = (int16_t)entry.x;
    state->pointer_y = (int16_t)entry.y;
    if (vertical)
        state->pointer_x = map_output_seam_coordinate(
            state->pointer_x, output->number, 1 - output->number, true, state);
    else
        state->pointer_y = map_output_seam_coordinate(
            state->pointer_y, output->number, 1 - output->number, false, state);
}

/* Walk the OS cursor one screen in direction, starting from `from`:
 * 1. An absolute report puts the cursor on the edge of the screen it is on now.
 * 2. One relative push makes the OS itself move it onto the next screen.
 * The board cannot pick a screen with an absolute report on macOS (current screen)
 * or Windows (main screen), so this is the only helper-free way across (#310). */
static void walk_one_screen(device_t *state, dh_mouse_coordinates_t from, int direction) {
    const dh_mouse_coordinates_t edge = dh_mouse_edge_coordinates(
        (dh_direction_t)direction, from, MIN_SCREEN_COORD, MAX_SCREEN_COORD);
    mouse_report_t edge_position = {
        .x = (int16_t)edge.x,
        .y = (int16_t)edge.y,
        .mode = ABSOLUTE,
        .buttons = state->mouse_buttons,
    };

    const output_t *output = &state->config.output[state->active_output];
    const dh_mouse_coordinates_t push =
        dh_mouse_nudge((dh_direction_t)direction, walk_push(output));
    mouse_report_t push_report = {
        .x = (int16_t)push.x,
        .y = (int16_t)push.y,
        .mode = RELATIVE,
        /* Force buttons to 0 for relative movement to avoid duplicating the button
           press state, which would leave the relative HID mouse permanently stuck
           down if the user is dragging an item while switching desktops. */
        .buttons = 0,
    };

    output_mouse_report(&edge_position, state);
    output_mouse_report(&push_report, state);
}

/* The board's units per relative count along direction; at least 1, so a
   zero from a bad config cannot divide by zero or nudge backwards. */
static int walk_speed(const output_t *output, int direction) {
    const int speed = dh_direction_is_vertical((dh_direction_t)direction) ? output->speed_y
                                                                          : output->speed_x;
    return speed > 0 ? speed : 1;
}


/* Where `counts` along one axis move a relative Windows cursor from `at`, in
   board units: Windows' own maths when saved (#312), with the part-pixel it
   keeps, else counts × the walk speed. A result past an edge is on the next
   monitor along. */
static int32_t windows_moved(device_t *state, const output_t *output, bool vertical,
                             uint32_t screen, int32_t at, int32_t counts) {
    return at + dh_windows_estimate_offset(
                    at, counts, output->pointer_speed,
                    (uint16_t)dh_screen_pixels(output, vertical, screen),
                    walk_speed(output, vertical ? DH_DIRECTION_TOP : DH_DIRECTION_LEFT),
                    &state->windows_part_pixel[output - state->config.output][vertical]);
}

/* A position past an edge, on the next monitor along. */
static int32_t on_next_monitor(int32_t at) {
    const int32_t span = MAX_SCREEN_COORD + 1;
    return (at % span + span) % span;
}

/* Sends `counts` along `direction` as relative reports Windows takes, and
   returns where they move its cursor from `at` on that axis. */
static int32_t send_relative(device_t *state, const output_t *output, uint32_t screen,
                             int direction, int32_t at, int32_t counts) {
    const bool vertical = dh_direction_is_vertical((dh_direction_t)direction);
    while (counts > 0) {
        const int32_t chunk = counts < MAX_SCREEN_COORD ? counts : MAX_SCREEN_COORD;
        const dh_mouse_coordinates_t move = dh_mouse_nudge((dh_direction_t)direction, chunk);
        mouse_report_t report = {.x = (int16_t)move.x, .y = (int16_t)move.y, .mode = RELATIVE};
        output_mouse_report(&report, state);
        at = windows_moved(state, output, vertical, screen, at, vertical ? move.y : move.x);
        counts -= chunk;
    }
    return at;
}

/* Where a walk's push leaves the cursor on the new screen: Windows moves it
 * from the edge the walk's absolute report put it on, past that edge. Windows
 * keeps a relative cursor there, so the board's pointer must match it, or the
 * next small move back would cross straight back (#310).
 * ponytail: ignores Enhance pointer precision; only helper-free crossings walk. */
static dh_mouse_coordinates_t walk_landing(device_t *state, const output_t *output,
                                           uint32_t screen, int direction,
                                           dh_mouse_coordinates_t from) {
    const bool vertical = dh_direction_is_vertical((dh_direction_t)direction);
    dh_mouse_coordinates_t at = dh_mouse_edge_coordinates(
        (dh_direction_t)direction, from, MIN_SCREEN_COORD, MAX_SCREEN_COORD);
    const dh_mouse_coordinates_t push = dh_mouse_nudge((dh_direction_t)direction,
                                                       walk_push(output));
    int32_t *axis = vertical ? &at.y : &at.x;
    *axis = windows_moved(state, output, vertical, screen, *axis, vertical ? push.y : push.x);
    *axis = on_next_monitor(*axis);
    return at;
}

/* The OS keeps the cursor at the same place across a screen chain, measured
   from the screens' own edges. Two screens of different sizes or hung at
   different heights therefore put it somewhere else than the coordinate the
   board carried over (#313); dh_screen_chain_keep works that out, and screens
   of one size hung level carry over untouched. */
static void keep_chain_perp(device_t *state, const output_t *output, uint32_t to_screen,
                            bool chain_vertical) {
    const int32_t units = chain_vertical ? state->pointer_x : state->pointer_y;
    const uint32_t from_screen = output->screen_index;
    /* Screens that hang wholly above or below one another share no row the OS
       can carry: use the same height setting a slip between them uses, so the
       cursor is spread over the screen that took it instead of collapsing to
       one row. Screens with rows in common keep dh_screen_chain_keep's exact
       row. */
    const int32_t kept =
        dh_screen_chain_shares_row(output, from_screen, to_screen, chain_vertical, units)
            ? dh_screen_chain_keep(output, from_screen, to_screen, chain_vertical, units)
            : dh_screen_slip_keep(output, from_screen, to_screen, chain_vertical, units,
                                  state->config.seam_slip_mode);
    if (chain_vertical)
        state->pointer_x = (int16_t)kept;
    else
        state->pointer_y = (int16_t)kept;
}

static void switch_virtual_desktop(device_t *state, output_t *output, int new_index, int direction) {
    const dh_mouse_coordinates_t pointer = {.x = state->pointer_x, .y = state->pointer_y};
    const uint32_t source_screen = (uint32_t)output->screen_index;
    const int32_t source_across = dh_mouse_along_seam((dh_direction_t)direction, pointer);
    const bool chain_vertical = dh_direction_is_vertical((dh_direction_t)direction);
    const bool was_relative = state->relative_mouse;
    switch (output->os) {
        case MACOS:
            walk_one_screen(state, pointer, direction);
            break;

        case WINDOWS:
            /* Off the absolute main screen, the report that hit the edge was
               absolute and stopped there; Windows would leave the cursor on
               the main screen until the next move. Walk it across now (#310).
               With a helper, skip the walk and its jump (#317): the next
               move takes the cursor across, and a seam crossing first asks
               the helper where it really is.
               Between relative screens, that report itself moved it across. */
            if (!state->relative_mouse &&
                !channel_output_helper_present((uint8_t)output->number)) {
                walk_one_screen(state, pointer, direction);
                const dh_mouse_coordinates_t landed =
                    walk_landing(state, output, (uint32_t)new_index, direction, pointer);
                state->pointer_x = (int16_t)landed.x;
                state->pointer_y = (int16_t)landed.y;
                keep_chain_perp(state, output, (uint32_t)new_index,
                                dh_direction_is_vertical((dh_direction_t)direction));
                (void)select_cursor_screen(state, (uint8_t)output->number, (uint8_t)new_index);
                return;
            }
            break;

        case LINUX:
        case ANDROID:
        case OTHER:
            /* Linux should treat all desktops as a single virtual screen, so you should leave
            screen_count at 1 and it should just work */
            break;
    }

    dh_mouse_coordinates_t entry = dh_mouse_entry_coordinates(
        (dh_direction_t)direction, pointer, MIN_SCREEN_COORD, MAX_SCREEN_COORD);
    /* Relative Windows: the overshoot update_mouse_position kept, past the
       far edge, is where Windows put the cursor on the new screen. */
    if (output->os == WINDOWS && state->relative_mouse) {
        const int32_t span = MAX_SCREEN_COORD + 1;
        if (pointer.x < MIN_SCREEN_COORD) entry.x = pointer.x + span;
        if (pointer.x > MAX_SCREEN_COORD) entry.x = pointer.x - span;
        if (pointer.y < MIN_SCREEN_COORD) entry.y = pointer.y + span;
        if (pointer.y > MAX_SCREEN_COORD) entry.y = pointer.y - span;
    }
    state->pointer_x = (int16_t)entry.x;
    state->pointer_y = (int16_t)entry.y;
    keep_chain_perp(state, output, (uint32_t)new_index,
                    dh_direction_is_vertical((dh_direction_t)direction));
    const bool selected =
        select_cursor_screen(state, (uint8_t)output->number, (uint8_t)new_index);
    if (selected && state->output_arrival_guard != DH_DIRECTION_NONE &&
        source_screen != state->output_arrival_screen &&
        (uint32_t)new_index == state->output_arrival_screen)
        clear_output_arrival_guard(state);
    /* A Windows monitor hung wholly above or below its neighbour shares no row
       it can cross on, so the next relative report cannot move the cursor onto
       it: Windows stops the cursor at the edge it is on. With the helper on,
       place it on the far screen's facing edge, the way a seam crossing does,
       and start the relative estimate at the pixel the helper placed it on
       (#323). When the board's geometry cannot prove the rows are apart, the
       placement waits for the next push along the chain: an aligned pair
       crosses on that report by itself, so the helper stays out of the way of
       an ordinary chain walk (#317), and a push across the chain places it
       then. Without the helper switch_virtual_desktop() has already walked it. */
    if (selected && output->os == WINDOWS &&
        (was_relative || state->relative_mouse) &&
        channel_output_helper_present((uint8_t)output->number)) {
        const bool back_to_absolute = was_relative && !state->relative_mouse;
        if (back_to_absolute ||
            !dh_screen_chain_shares_row(output, source_screen, (uint32_t)new_index,
                                        chain_vertical, source_across)) {
            const int32_t along = chain_vertical ? state->pointer_x : state->pointer_y;
            const uint16_t position = (uint16_t)(
                ((uint32_t)along * DH_SEAM_POSITION_MAX + MAX_SCREEN_COORD / 2) /
                MAX_SCREEN_COORD);
            request_placement_locked(state, (uint8_t)output->number, (uint8_t)new_index,
                                     output->chain_direction,
                                     (uint8_t)dh_opposite_direction((dh_direction_t)direction),
                                     position);
            const int32_t span = dh_screen_pixels(output, !chain_vertical, (uint32_t)new_index);
            if (span) {
                const int32_t px = dh_place_along(position, span);
                const int16_t units = (int16_t)(
                    (px * (MAX_SCREEN_COORD + 1) + span - 1) / span);
                if (chain_vertical)
                    state->pointer_x = units;
                else
                    state->pointer_y = units;
            }
        } else if (state->relative_mouse) {
            state->chain_place_pending = (uint8_t)direction;
        }
    }
}

#define ACCEL_POINTS 7
#define CURSOR_REANCHOR_TIMEOUT_US 30000u

static uint32_t unsigned_magnitude(int32_t value) {
    return value < 0 ? 0u - (uint32_t)value : (uint32_t)value;
}

static dh_mouse_layout_t mouse_layout_for(const output_t *output) {
    return (dh_mouse_layout_t){
        .chain_direction = (dh_direction_t)output->chain_direction,
        .border_direction = (dh_direction_t)output->border_direction,
        .border_direction_2 = (dh_direction_t)output->border_direction_2,
        .border_screen = output->border_screen,
        .border_screen_2 = output->border_screen_2,
    };
}

/* Which screen of the other computer a crossing in this direction comes out
   on: what the seam that answers to it names, or 0 for the screen its cursor
   was last on (which is what a single seam has always done). */
static uint8_t seam_target_screen(const output_t *output, int direction) {
    if ((dh_direction_t)output->border_direction == (dh_direction_t)direction)
        return output->border_target_screen;
    if ((dh_direction_t)output->border_direction_2 == (dh_direction_t)direction)
        return output->border_target_screen_2;
    return 0;
}

/* A seam that covers only part of its edge blocks the rest of it. Where that
   edge is also the way back along this computer's own chain, the uncovered part
   is a chain crossing: the lower half of B's second screen going left belongs
   to B's main screen, not to a refused output crossing. Returns the transition
   itself, before the held-button rule keeps an output crossing from dragging a
   window between computers: a chain crossing stays on this computer. */
static dh_mouse_transition_t seam_or_chain_transition(const device_t *state,
                                                      const output_t *output, int direction,
                                                      dh_mouse_transition_t transition) {
    if (transition != DH_MOUSE_TRANSITION_OUTPUT || output->screen_index <= 1 ||
        (dh_direction_t)direction !=
            dh_opposite_direction((dh_direction_t)output->chain_direction))
        return transition;
    const dh_mouse_coordinates_t pointer = {.x = state->pointer_x, .y = state->pointer_y};
    const int32_t along = dh_mouse_along_seam((dh_direction_t)direction, pointer);
    const uint16_t normalized = (uint16_t)(
        ((uint32_t)along * DH_SEAM_POSITION_MAX + MAX_SCREEN_COORD / 2) / MAX_SCREEN_COORD);
    const output_t *target = &state->config.output[1 - state->active_output];
    dh_seam_entry_t ignored;
    if (dh_seam_resolve_crossing(output->seam_ranges, target->seam_ranges, (uint8_t)direction,
                                 output->screen_index, output->screen_count,
                                 target->screen_count, normalized,
                                 &ignored) == DH_SEAM_CROSSING_BLOCKED)
        return DH_MOUSE_TRANSITION_CHAIN_BACK;
    return transition;
}

static uint16_t jump_threshold_for(const device_t *state, output_t *output,
                                   enum screen_pos_e direction) {
    const dh_mouse_layout_t layout = mouse_layout_for(output);
    const dh_mouse_transition_t transition = seam_or_chain_transition(
        state, output, direction,
        dh_mouse_transition_for(&layout, output->screen_index, output->screen_count,
                                (dh_direction_t)direction));
    /* Along Windows' monitor chain, a secondary monitor shares its outer
       pixel with the adjacent monitor in Windows' coordinate space. With a
       helper present, asking at the first pixel past the seam lets the source
       query precede any movement; forwarding motion while accumulating the
       configured threshold would put Windows on the adjacent monitor first. */
    const dh_direction_t movement = (dh_direction_t)direction;
    const dh_direction_t chain_direction = (dh_direction_t)output->chain_direction;
    const bool windows_monitor_can_slip =
        (movement == chain_direction && output->screen_index < output->screen_count) ||
        (movement == dh_opposite_direction(chain_direction) && output->screen_index > 1);
    const bool relative_windows_with_helper =
        transition == DH_MOUSE_TRANSITION_OUTPUT && state->relative_mouse &&
        output->os == WINDOWS && output->screen_index > 1 &&
        channel_output_helper_present(state->active_output) && windows_monitor_can_slip;
    return transition == DH_MOUSE_TRANSITION_OUTPUT && !relative_windows_with_helper
               ? state->config.jump_threshold
               : 0;
}

typedef struct {
    enum screen_pos_e direction;
    int overshoot;
} screen_boundary_crossing_t;

static dh_mouse_transition_t actionable_transition_for(
    const device_t *state, const output_t *output, enum screen_pos_e direction, int buttons) {
    /* A boot-mode host cannot report its pointer, so the firmware position is
       a guess that drifts from it. Boot mode switches by hotkey only (#67). */
    if (direction == NONE || state->switch_lock || state->gaming_mode ||
        state->boot_mouse_mode[state->active_output])
        return DH_MOUSE_TRANSITION_NONE;
    const dh_mouse_layout_t layout = mouse_layout_for(output);
    const dh_mouse_transition_t transition = seam_or_chain_transition(
        state, output, direction,
        dh_mouse_transition_for(&layout, output->screen_index, output->screen_count,
                                (dh_direction_t)direction));
    return transition == DH_MOUSE_TRANSITION_OUTPUT && buttons
               ? DH_MOUSE_TRANSITION_NONE
               : transition;
}

static void cursor_crossing_clear(device_t *state) {
    state->cursor_crossing = (cursor_crossing_t){.phase = CURSOR_CROSSING_IDLE};
}

static uint8_t next_cursor_query_id(device_t *state) {
    if (++state->next_cursor_query_id == 0)
        ++state->next_cursor_query_id;
    return state->next_cursor_query_id;
}

/* The caller holds the crossing lock: every step stays atomic with the
   check-and-cross that asked the question. */
static bool query_source_cursor_locked(device_t *state, int direction,
                                       dh_mouse_transition_t transition,
                                       cursor_crossing_kind_t kind) {
    const uint8_t query_id = next_cursor_query_id(state);
    state->cursor_crossing = (cursor_crossing_t){
        .phase = CURSOR_CROSSING_WAITING,
        .kind = kind,
        .direction = (uint8_t)direction,
        .output = state->active_output,
        .query_id = query_id,
        .target_screen = (uint8_t)state->config.output[state->active_output].screen_index,
        /* A screen sync remembers where along the queried edge it was asked:
           an answer after the pointer moved along that edge is stale too. */
        .target_position = kind == CURSOR_CROSSING_SCREEN_SYNC
                               ? (uint16_t)(dh_direction_is_vertical((dh_direction_t)direction)
                                                ? state->pointer_x
                                                : state->pointer_y)
                               : 0,
        .started_us = time_us_32(),
    };
    cursor_trace_event(state, DH_CURSOR_TRACE_QUERY, query_id, 0, 0,
                       (uint8_t)direction, (uint8_t)transition);
    const cursor_query_result_t result = channel_query_cursor(state->active_output, query_id);
    if (result != CURSOR_QUERY_UNAVAILABLE) {
        if (result == CURSOR_QUERY_SENT &&
            state->cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
            state->cursor_crossing.query_id == query_id)
            state->cursor_crossing.query_sent = true;
        return true;
    }
    if (state->cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
        state->cursor_crossing.query_id == query_id)
        cursor_crossing_clear(state);
    cursor_trace_event(state, DH_CURSOR_TRACE_CANCEL, query_id, 0, 0,
                       (uint8_t)direction, (uint8_t)transition);
    return false;
}

static bool query_source_cursor(device_t *state, int direction,
                                dh_mouse_transition_t transition,
                                cursor_crossing_kind_t kind) {
    cursor_crossing_enter();
    const bool started = query_source_cursor_locked(state, direction, transition, kind);
    cursor_crossing_exit();
    return started;
}

static screen_boundary_crossing_t screen_boundary_crossing(
    const device_t *state,
    output_t *output,
    int position,
    int offset,
    enum screen_pos_e negative_direction,
    enum screen_pos_e positive_direction) {
    const enum screen_pos_e direction =
        (offset < 0) ? negative_direction : positive_direction;
    if (offset == 0)
        return (screen_boundary_crossing_t){.direction = NONE};

    const int threshold = jump_threshold_for(state, output, direction);
    const int next_position = position + offset;

    if (next_position < MIN_SCREEN_COORD - threshold)
        return (screen_boundary_crossing_t){
            .direction = negative_direction,
            .overshoot = MIN_SCREEN_COORD - next_position,
        };
    if (next_position > MAX_SCREEN_COORD + threshold)
        return (screen_boundary_crossing_t){
            .direction = positive_direction,
            .overshoot = next_position - MAX_SCREEN_COORD,
        };
    return (screen_boundary_crossing_t){.direction = NONE};
}

int32_t move_and_keep_on_screen(int position, int offset) {
    if (position + offset < MIN_SCREEN_COORD)
        return MIN_SCREEN_COORD;
    if (position + offset > MAX_SCREEN_COORD)
        return MAX_SCREEN_COORD;
    return position + offset;
}

float calculate_mouse_acceleration_factor(int32_t offset_x, int32_t offset_y) {
    const struct curve {
        int value;
        float factor;
    } acceleration[ACCEL_POINTS] = {
        {2, 1}, {5, 1.1}, {15, 1.4}, {30, 1.9}, {45, 2.6}, {60, 3.4}, {70, 4.0},
    };

    if (offset_x == 0 && offset_y == 0)
        return 1.0;
    if (!global_state.config.enable_acceleration)
        return 1.0;

    const float magnitude = sqrtf((float)(offset_x * offset_x) + (float)(offset_y * offset_y));
    if (magnitude <= acceleration[0].value)
        return acceleration[0].factor;
    if (magnitude >= acceleration[ACCEL_POINTS - 1].value)
        return acceleration[ACCEL_POINTS - 1].factor;

    for (int i = 0; i < ACCEL_POINTS - 1; i++) {
        if (magnitude < acceleration[i + 1].value) {
            const struct curve *lower = &acceleration[i];
            const struct curve *upper = &acceleration[i + 1];
            const float interpolation =
                (magnitude - lower->value) / (upper->value - lower->value);
            return lower->factor + interpolation * (upper->factor - lower->factor);
        }
    }
    return 1.0;
}

mouse_report_t create_mouse_report(device_t *state, mouse_values_t *values) {
    mouse_report_t report = {
        .buttons = values->buttons,
        .x = state->pointer_x,
        .y = state->pointer_y,
        .wheel = values->wheel,
        .pan = values->pan,
        .mode = ABSOLUTE,
    };

    if (state->boot_mouse_mode[state->active_output] ||
        dh_mouse_reports_are_relative(state->relative_mouse, state->gaming_mode)) {
        report.x = values->move_x;
        report.y = values->move_y;
        report.mode = state->boot_mouse_mode[state->active_output]
                          ? BOOT_RELATIVE : RELATIVE;
    }

    return report;
}

/* A Windows screen past the main one is driven by relative counts, so the
   board's pointer there is only an estimate: the OS can hand the cursor back to
   the main screen without the board seeing it. Then every seam that lives on
   screen 1 answers nothing — the user pushes at the bottom edge of what they see
   and nothing happens — and nothing in that path ever asks, so the board stays
   on the wrong screen until a push that *does* cross (the chain, in the reverse
   direction) repairs it. Pushing at an edge that answers nothing is the one
   moment that says so, so ask the helper where the cursor really is; the answer
   corrects the screen and the push is made again from there. */
/* The push crossed nothing — is that because the screen the board thinks it is
   on has no seam in that direction while another screen of this output has
   one? Only then does the answer change anything. A monitor's own outer edge
   has no seam in that direction on any screen, and asking there would put a
   query on every push against it. */
static bool sync_would_change_the_answer(const output_t *output, enum screen_pos_e direction) {
    const dh_mouse_layout_t layout = mouse_layout_for(output);
    for (uint32_t screen = 1; screen <= output->screen_count; screen++)
        if (screen != output->screen_index &&
            dh_mouse_transition_for(&layout, screen, output->screen_count,
                                    (dh_direction_t)direction) != DH_MOUSE_TRANSITION_NONE)
            return true;
    return false;
}

/* Is this report still the push that asked the screen sync? The report must
   travel in the queried direction, dominate any cross-axis component, and any
   cross-axis motion must be clamped at the edge (a slightly diagonal hand at a
   corner is still the same push; an inward cross-axis move changes the along
   coordinate and makes the question stale). */
static bool sync_axis_would_cross(device_t *state, output_t *current, int32_t move,
                                  int16_t position, bool vertical, int16_t buttons) {
    if (move == 0)
        return false;
    int32_t offset;
    if (state->relative_mouse) {
        int8_t part = state->windows_part_pixel[state->active_output][vertical ? 1 : 0];
        offset = dh_windows_estimate_offset(
            position, move, current->pointer_speed,
            (uint16_t)dh_screen_pixels(current, vertical, current->screen_index),
            vertical ? current->speed_y : current->speed_x, &part);
    } else {
        offset = (int32_t)round(move * (vertical ? current->speed_y : current->speed_x));
    }
    const screen_boundary_crossing_t boundary = screen_boundary_crossing(
        state, current, position, offset, vertical ? TOP : LEFT, vertical ? BOTTOM : RIGHT);
    if (boundary.direction == NONE)
        return false;
    if ((uint8_t)boundary.direction == state->output_arrival_guard &&
        state->output_arrival_reverse + unsigned_magnitude(move) <=
            state->config.jump_threshold)
        return false;
    return actionable_transition_for(state, current, boundary.direction, buttons) !=
           DH_MOUSE_TRANSITION_NONE;
}

static bool sync_push_continues(device_t *state, uint8_t direction,
                                int32_t move_x, int32_t move_y, int16_t x, int16_t y,
                                int16_t buttons) {
    const uint32_t mx = unsigned_magnitude(move_x);
    const uint32_t my = unsigned_magnitude(move_y);
    const bool cross_clamped_y =
        move_y < 0 ? y == MIN_SCREEN_COORD : move_y > 0 ? y == MAX_SCREEN_COORD : true;
    const bool cross_clamped_x =
        move_x < 0 ? x == MIN_SCREEN_COORD : move_x > 0 ? x == MAX_SCREEN_COORD : true;
    output_t *current = &state->config.output[state->active_output];
    if (sync_axis_would_cross(state, current, move_x, x, false, buttons) ||
        sync_axis_would_cross(state, current, move_y, y, true, buttons))
        return false;
    switch (direction) {
        case RIGHT: return move_x > 0 && mx >= my && cross_clamped_y;
        case LEFT: return move_x < 0 && mx >= my && cross_clamped_y;
        case BOTTOM: return move_y > 0 && my >= mx && cross_clamped_x;
        case TOP: return move_y < 0 && my >= mx && cross_clamped_x;
        default: return false;
    }
}

static void send_mouse_report(device_t *state, mouse_values_t *values) {
    mouse_report_t report = create_mouse_report(state, values);
    output_mouse_report(&report, state);
}

static void sync_source_screen(device_t *state, enum screen_pos_e direction,
                               bool may_replace_stale) {
    /* A stale screen sync is still waiting for an answer that can no longer
       be used. A new push at an edge may replace it with the question that
       push needs, or that push would never be resolved. */
    cursor_crossing_enter();
    const cursor_crossing_phase_t phase = state->cursor_crossing.phase;
    const bool stale_sync =
        phase == CURSOR_CROSSING_WAITING &&
        state->cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
        state->cursor_crossing.target_position == CURSOR_SYNC_STALE_POSITION;
    const bool confirmed = screen_sync_edge_is_confirmed(state, (uint8_t)direction);
    const uint8_t confirmed_direction = state->screen_sync_confirmation.direction;
    if (direction != NONE && confirmed_direction != DH_DIRECTION_NONE && !confirmed)
        forget_screen_sync_confirmation_locked(state);
    cursor_crossing_exit();
    if (direction == NONE || !state->relative_mouse || state->switch_lock ||
        state->gaming_mode || state->boot_mouse_mode[state->active_output] ||
        confirmed ||
        (phase != CURSOR_CROSSING_IDLE && !(stale_sync && may_replace_stale)) ||
        !channel_output_helper_present(state->active_output) ||
        !sync_would_change_the_answer(&state->config.output[state->active_output], direction))
        return;
    (void)query_source_cursor(state, direction, DH_MOUSE_TRANSITION_NONE,
                              CURSOR_CROSSING_SCREEN_SYNC);
}

static void do_screen_switch_locked(device_t *state, int direction);

static void restore_unreported_cursor_motion(device_t *state, int8_t part_x,
                                             int8_t part_y, uint8_t guard,
                                             uint8_t arrival_screen,
                                             uint16_t reverse) {
    state->windows_part_pixel[state->active_output][0] = part_x;
    state->windows_part_pixel[state->active_output][1] = part_y;
    state->output_arrival_guard = guard;
    state->output_arrival_screen = arrival_screen;
    state->output_arrival_reverse = reverse;
}

static enum screen_pos_e update_mouse_position_internal(device_t *state,
                                                        mouse_values_t *values,
                                                        bool send_report) {
    /* A relative-source output crossing is a short transaction: its helper
       must report the OS cursor before seam mapping can finish. Fast diagonal
       packets can otherwise take a monitor-chain seam while that query is in
       flight, changing screen_index underneath the pending output crossing.
       Hold positional motion until the transaction resolves, while still
       forwarding buttons, wheel and pan through create_mouse_report(). */
    /* A screen sync waiting for its answer is a question, not a crossing:
       holding motion for it would freeze the pointer for the whole timeout
       whenever the answer is slow or never comes. When its answer moves the
       screen, hold motion until mouse_crossing_task has made the crossing it
       was asked about, so no report slips between the answer and the replay.
       A cancelled or unanswered sync is not a crossing at all.
       do_screen_switch makes the same distinction. */
    const int32_t input_move_x = values->move_x;
    const int32_t input_move_y = values->move_y;
    int16_t start_x = 0;
    int16_t start_y = 0;
    cursor_crossing_enter();
    start_x = state->pointer_x;
    start_y = state->pointer_y;
    const bool screen_sync_replay =
        state->cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
        state->cursor_crossing.phase == CURSOR_CROSSING_REANCHORED;
    const bool crossing_pending =
        state->cursor_crossing.phase != CURSOR_CROSSING_IDLE &&
        (state->cursor_crossing.kind != CURSOR_CROSSING_SCREEN_SYNC || screen_sync_replay);
    const uint8_t pending_query_id = state->cursor_crossing.query_id;
    const uint8_t pending_direction = state->cursor_crossing.direction;
    const uint8_t pending_sync_id =
        state->cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
                state->cursor_crossing.phase == CURSOR_CROSSING_WAITING
            ? state->cursor_crossing.query_id : 0;
    /* A screen sync question is about the push that asked it. Any new motion
       other than a clamped continuation of that push makes it stale before the
       report is computed, so an answer arriving during this report cannot be
       accepted and then discard the report. */
    if (pending_sync_id != 0 &&
        (input_move_x != 0 || input_move_y != 0) &&
        !sync_push_continues(state, pending_direction, input_move_x, input_move_y,
                             start_x, start_y, values->buttons))
        state->cursor_crossing.target_position = CURSOR_SYNC_STALE_POSITION;
    if (crossing_pending) {
        cursor_trace_event(state, DH_CURSOR_TRACE_INPUT, pending_query_id,
                           values->move_x, values->move_y, pending_direction,
                           DH_MOUSE_TRANSITION_OUTPUT);
        values->move_x = 0;
        values->move_y = 0;
        state->mouse_buttons = values->buttons;
        if (send_report)
            send_mouse_report(state, values);
        cursor_crossing_exit();
        return NONE;
    }
    cursor_crossing_exit();

    /* If a screen sync answer resolves this report while it is being worked
       out, the report is dropped and these side effects must be dropped with
       it; otherwise a bounce guard would be cleared by a report that never
       moved the pointer. */
    const uint8_t arrival_guard_before = state->output_arrival_guard;
    const uint8_t arrival_screen_before = state->output_arrival_screen;
    const uint16_t arrival_reverse_before = state->output_arrival_reverse;

    /* A chain crossing onto a relative Windows screen whose geometry cannot
       prove the rows are apart (#317). Keep the estimate until the user moves
       along the chain: a push across the chain asks the helper to place the
       cursor on the far edge and reads it back before motion resumes, while
       motion across the chain leaves the pending placement for later. An
       opposite push means the user is going back, so forget it. */
    if (state->chain_place_pending != DH_DIRECTION_NONE) {
        const uint8_t pending = state->chain_place_pending;
        output_t *pending_output = &state->config.output[state->active_output];
        if (!state->relative_mouse || pending_output->os != WINDOWS ||
            pending_output->screen_index < 2 ||
            !channel_output_helper_present((uint8_t)pending_output->number)) {
            state->chain_place_pending = DH_DIRECTION_NONE;
        } else {
            const bool vertical = dh_direction_is_vertical((dh_direction_t)pending);
            const int32_t along_move = vertical ? values->move_y : values->move_x;
            const int32_t across_move = vertical ? values->move_x : values->move_y;
            const bool forward = pending == RIGHT || pending == BOTTOM ? along_move > 0
                                                                       : along_move < 0;
            const bool backward = pending == RIGHT || pending == BOTTOM ? along_move < 0
                                                                        : along_move > 0;
            if (forward && unsigned_magnitude(along_move) >= unsigned_magnitude(across_move)) {
                cursor_crossing_enter();
                /* A screen-sync answer may have moved the screen and left a
                   replay owed while this report was being worked out; that
                   replay wins and the pending placement waits for a later
                   report. A waiting question is not in flight and may be
                   replaced by the placement. */
                const bool replay_owed =
                    state->cursor_crossing.phase != CURSOR_CROSSING_IDLE &&
                    (state->cursor_crossing.kind != CURSOR_CROSSING_SCREEN_SYNC ||
                     state->cursor_crossing.phase == CURSOR_CROSSING_REANCHORED);
                if (!replay_owed && state->chain_place_pending == (uint8_t)pending) {
                    const int32_t along =
                        vertical ? state->pointer_x : state->pointer_y;
                    const uint16_t position = (uint16_t)(
                        ((uint32_t)along * DH_SEAM_POSITION_MAX + MAX_SCREEN_COORD / 2) /
                        MAX_SCREEN_COORD);
                    const uint8_t query_id = next_cursor_query_id(state);
                    state->cursor_crossing = (cursor_crossing_t){
                        .phase = CURSOR_CROSSING_WAITING,
                        .kind = CURSOR_CROSSING_CHAIN_PLACEMENT,
                        .direction = pending,
                        .output = state->active_output,
                        .query_id = query_id,
                        .target_screen = pending_output->screen_index,
                        .target_position = position,
                        .started_us = time_us_32(),
                    };
                    state->chain_place_pending = DH_DIRECTION_NONE;
                    remember_placement_locked(
                        state, state->active_output, pending_output->screen_index,
                        (uint8_t)dh_opposite_direction((dh_direction_t)pending), false);
                    cursor_crossing_exit();
                    if (channel_place_cursor_correlated(
                            state->active_output, pending_output->screen_index,
                            pending_output->chain_direction,
                            (uint8_t)dh_opposite_direction((dh_direction_t)pending),
                            position, query_id)) {
                        values->move_x = 0;
                        values->move_y = 0;
                        state->mouse_buttons = values->buttons;
                        if (send_report) {
                            cursor_crossing_enter();
                            send_mouse_report(state, values);
                            cursor_crossing_exit();
                        }
                        return NONE;
                    }
                    cursor_crossing_enter();
                    clear_placement_requests_locked(state);
                    if (state->cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
                        state->cursor_crossing.kind == CURSOR_CROSSING_CHAIN_PLACEMENT &&
                        state->cursor_crossing.output == state->active_output &&
                        state->cursor_crossing.query_id == query_id)
                        cursor_crossing_clear(state);
                    cursor_crossing_exit();
                } else {
                    cursor_crossing_exit();
                }
            } else if (backward && unsigned_magnitude(along_move) >= unsigned_magnitude(across_move)) {
                state->chain_place_pending = DH_DIRECTION_NONE;
            }
        }
    }

    /* A screen sync answered while this report was being worked out: hold
       it, and let mouse_crossing_task complete the crossing from the answer's
       position rather than overwrite that position with this report. */
    cursor_crossing_enter();
    const bool sync_resolved =
        pending_sync_id != 0 &&
        state->cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
        state->cursor_crossing.query_id == pending_sync_id &&
        state->cursor_crossing.phase == CURSOR_CROSSING_REANCHORED;
    /* An overshoot kept for a relative chain switch (below) is spent by
       now: the switch happened, or it timed out and did not. */
    if (!sync_resolved) {
        state->pointer_x = (int16_t)move_and_keep_on_screen(state->pointer_x, 0);
        state->pointer_y = (int16_t)move_and_keep_on_screen(state->pointer_y, 0);
    } else {
        state->output_arrival_guard = arrival_guard_before;
        state->output_arrival_screen = arrival_screen_before;
        state->output_arrival_reverse = arrival_reverse_before;
    }
    if (sync_resolved) {
        values->move_x = 0;
        values->move_y = 0;
        state->mouse_buttons = values->buttons;
        if (send_report)
            send_mouse_report(state, values);
        cursor_crossing_exit();
        return NONE;
    }
    cursor_crossing_exit();

    output_t *current = &state->config.output[state->active_output];
    /* A relative report carries the raw counts, with neither acceleration
       nor zoom, so the estimate of where they put the cursor has neither. */
    uint8_t reduce_speed = state->mouse_zoom && !state->relative_mouse
                               ? MOUSE_ZOOM_SCALING_FACTOR : 0;
    float acceleration = state->relative_mouse
                             ? 1.0f
                             : calculate_mouse_acceleration_factor(values->move_x,
                                                                   values->move_y);
    int offset_x = round(values->move_x * acceleration * (current->speed_x >> reduce_speed));
    int offset_y = round(values->move_y * acceleration * (current->speed_y >> reduce_speed));
    const int8_t part_x_before = state->windows_part_pixel[state->active_output][0];
    const int8_t part_y_before = state->windows_part_pixel[state->active_output][1];
    /* Windows moves a relative cursor by its own maths; copy it when the
       pointer speed and monitor size are saved (#312). */
    if (state->relative_mouse) {
        offset_x = dh_windows_estimate_offset(state->pointer_x, values->move_x,
                                              current->pointer_speed,
                                              (uint16_t)dh_screen_pixels(current, false,
                                                                       current->screen_index),
                                              current->speed_x,
                                              &state->windows_part_pixel[state->active_output][0]);
        offset_y = dh_windows_estimate_offset(state->pointer_y, values->move_y,
                                              current->pointer_speed,
                                              (uint16_t)dh_screen_pixels(current, true,
                                                                       current->screen_index),
                                              current->speed_y,
                                              &state->windows_part_pixel[state->active_output][1]);
    }
    const screen_boundary_crossing_t horizontal =
        screen_boundary_crossing(state, current, state->pointer_x, offset_x, LEFT, RIGHT);
    const screen_boundary_crossing_t vertical =
        screen_boundary_crossing(state, current, state->pointer_y, offset_y, TOP, BOTTOM);
    bool horizontal_actionable =
        actionable_transition_for(state, current, horizontal.direction, values->buttons) !=
        DH_MOUSE_TRANSITION_NONE;
    bool vertical_actionable =
        actionable_transition_for(state, current, vertical.direction, values->buttons) !=
        DH_MOUSE_TRANSITION_NONE;
    const dh_direction_t arrival_guard = (dh_direction_t)state->output_arrival_guard;
    if (arrival_guard != DH_DIRECTION_NONE) {
        const int32_t raw_guard_axis = dh_direction_is_vertical(arrival_guard)
                                           ? values->move_y
                                           : values->move_x;
        const int32_t raw_cross_axis = dh_direction_is_vertical(arrival_guard)
                                           ? values->move_x
                                           : values->move_y;
        const uint32_t guard_magnitude = unsigned_magnitude(raw_guard_axis);
        const uint32_t cross_magnitude = unsigned_magnitude(raw_cross_axis);
        const bool moved_inward =
            guard_magnitude >= cross_magnitude &&
            ((arrival_guard == DH_DIRECTION_LEFT && offset_x > 0) ||
             (arrival_guard == DH_DIRECTION_RIGHT && offset_x < 0) ||
             (arrival_guard == DH_DIRECTION_TOP && offset_y > 0) ||
             (arrival_guard == DH_DIRECTION_BOTTOM && offset_y < 0));
        const bool moved_reverse =
            (arrival_guard == DH_DIRECTION_LEFT && raw_guard_axis < 0) ||
            (arrival_guard == DH_DIRECTION_RIGHT && raw_guard_axis > 0) ||
            (arrival_guard == DH_DIRECTION_TOP && raw_guard_axis < 0) ||
            (arrival_guard == DH_DIRECTION_BOTTOM && raw_guard_axis > 0);
        if (moved_reverse) {
            const uint32_t accumulated =
                state->output_arrival_reverse + guard_magnitude;
            state->output_arrival_reverse = (uint16_t)(
                accumulated > UINT16_MAX ? UINT16_MAX : accumulated);
        }
        const bool deliberate_reverse =
            state->output_arrival_reverse > state->config.jump_threshold;
        if (moved_inward || deliberate_reverse) {
            clear_output_arrival_guard(state);
        } else {
            if (horizontal.direction == (enum screen_pos_e)arrival_guard)
                horizontal_actionable = false;
            if (vertical.direction == (enum screen_pos_e)arrival_guard)
                vertical_actionable = false;
        }
    }
    const enum screen_pos_e direction =
        vertical_actionable &&
                (!horizontal_actionable || vertical.overshoot > horizontal.overshoot)
            ? vertical.direction
            : horizontal_actionable ? horizontal.direction : NONE;
    const dh_mouse_transition_t chosen_transition =
        actionable_transition_for(state, current, direction, values->buttons);
    /* On Windows' relative monitors, the crossing report itself can move the
       cursor onto an adjacent monitor before the source query sees where it
       started. This applies both to output seams and to the local chain when
       a trimmed output seam leaves its edge blocked. Suppress that report's
       motion and ask first; the helper-confirmed position then re-anchors the
       relative source or resumes the crossing. Wheel, pan and buttons still
       travel with a zero-motion report. */
    const bool source_query_transition =
        chosen_transition == DH_MOUSE_TRANSITION_OUTPUT ||
        chosen_transition == DH_MOUSE_TRANSITION_CHAIN_BACK;
    const bool suppress_relative_report_motion =
        state->relative_mouse && source_query_transition &&
        channel_output_helper_present(state->active_output);
    if (horizontal.direction != NONE || vertical.direction != NONE) {
        cursor_trace_event(state, DH_CURSOR_TRACE_DECISION, 0, values->move_x,
                           values->move_y, (uint8_t)direction,
                           (uint8_t)chosen_transition);
    }

    /* Relative reports (Windows secondary monitors) otherwise let the OS take
       the losing seam before firmware performs the winning transition. Keep
       only the winning-axis motion in a simultaneous actionable crossing. */
    if (state->relative_mouse && horizontal_actionable && vertical_actionable) {
        if (dh_direction_is_vertical((dh_direction_t)direction))
            values->move_x = 0;
        else
            values->move_y = 0;
    }

    /* Commit the pointer under the crossing lock: a screen sync answer that
       arrived while this report was being worked out must win over the
       report, and a report that does move the pointer makes any still-waiting
       screen sync stale in the same step, leaving no window in between. */
    cursor_crossing_enter();
    const bool sync_resolved_now =
        pending_sync_id != 0 &&
        state->cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
        state->cursor_crossing.query_id == pending_sync_id &&
        state->cursor_crossing.phase == CURSOR_CROSSING_REANCHORED;
    if (sync_resolved_now) {
        restore_unreported_cursor_motion(state, part_x_before, part_y_before,
                                         arrival_guard_before, arrival_screen_before,
                                         arrival_reverse_before);
        values->move_x = 0;
        values->move_y = 0;
        state->mouse_buttons = values->buttons;
        if (send_report)
            send_mouse_report(state, values);
        cursor_crossing_exit();
        return NONE;
    }
    /* A crossing report chooses one seam below, but it may have overshot both
       axes near a corner. Keep every crossing axis at its last valid position
       so the unchosen seam cannot become a synthetic exact corner on the next
       report. This is the vertical-layout behavior proven in the #28 prior
       art, combined with our farther-overshoot arbitration. */
    if (!horizontal_actionable)
        state->pointer_x = move_and_keep_on_screen(state->pointer_x, offset_x);
    if (!vertical_actionable)
        state->pointer_y = move_and_keep_on_screen(state->pointer_y, offset_y);
    /* A relative report that takes a chain seam moves the Windows cursor past
       it by the overshoot. Keep that on the chosen axis, unclamped, so
       switch_virtual_desktop can enter where Windows put it (#310). */
    if (state->relative_mouse && chosen_transition != DH_MOUSE_TRANSITION_NONE &&
        chosen_transition != DH_MOUSE_TRANSITION_OUTPUT) {
        if (dh_direction_is_vertical((dh_direction_t)direction))
            state->pointer_y = (int16_t)(state->pointer_y + offset_y);
        else
            state->pointer_x = (int16_t)(state->pointer_x + offset_x);
    }
    const bool pending_sync_waiting =
        pending_sync_id != 0 &&
        state->cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
        state->cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
        state->cursor_crossing.query_id == pending_sync_id;
    if (pending_sync_waiting) {
        if (state->pointer_x != start_x || state->pointer_y != start_y)
            state->cursor_crossing.target_position = CURSOR_SYNC_STALE_POSITION;
        if (!position_is_on_screen_edge(state->pointer_x, state->pointer_y,
                                        state->cursor_crossing.direction))
            state->cursor_crossing.queried_edge_left = true;
    }
    forget_screen_sync_confirmation_if_left_locked(state);
    state->mouse_buttons = values->buttons;
    /* Send the report before asking a new question: an answer can then only
       follow the report it belongs after, never overtake it. */
    if (send_report) {
        if (suppress_relative_report_motion) {
            mouse_values_t report_values = *values;
            report_values.move_x = 0;
            report_values.move_y = 0;
            send_mouse_report(state, &report_values);
        } else {
            send_mouse_report(state, values);
        }
    }
    /* In the report path the crossing this report chose runs here, before the
       lock is dropped, so an answer cannot change the screen between the report
       that decided it and the switch that carries it out. */
    if (send_report && direction != NONE)
        do_screen_switch_locked(state, direction);
    const bool source_motion_withheld =
        send_report && suppress_relative_report_motion &&
        state->cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
        (state->cursor_crossing.kind == CURSOR_CROSSING_SOURCE_REANCHOR ||
         state->cursor_crossing.kind == CURSOR_CROSSING_CHAIN_REANCHOR) &&
        state->cursor_crossing.output == state->active_output;
    if (source_motion_withheld) {
        state->pointer_x = start_x;
        state->pointer_y = start_y;
        restore_unreported_cursor_motion(state, part_x_before, part_y_before,
                                         arrival_guard_before, arrival_screen_before,
                                         arrival_reverse_before);
    }
    cursor_crossing_exit();
    /* Nothing crosses here — but the push was at an edge, and in relative mode
       that is the one symptom of the estimate being on a screen the cursor has
       left. Ask. */
    if (direction == NONE && (vertical.direction != NONE || horizontal.direction != NONE)) {
        const enum screen_pos_e edge_direction =
            vertical.direction != NONE &&
                    (horizontal.direction == NONE || vertical.overshoot > horizontal.overshoot)
                ? vertical.direction : horizontal.direction;
        /* Ask when the push reaches the edge or is held there. A drag that
           only slides along an edge changes neither the edge coordinate nor
           the pointer's distance from it, so it neither asks nor replaces the
           question on every report. */
        const bool unchanged =
            state->pointer_x == start_x && state->pointer_y == start_y;
        const bool reached_edge =
            dh_direction_is_vertical((dh_direction_t)edge_direction)
                ? state->pointer_y != start_y : state->pointer_x != start_x;
        sync_source_screen(state, edge_direction, unchanged || reached_edge);
    }
    return direction;
}

enum screen_pos_e update_mouse_position(device_t *state, mouse_values_t *values) {
    cursor_crossing_enter();
    state->mouse_report_active = true;
    cursor_crossing_exit();
    const enum screen_pos_e direction = update_mouse_position_internal(state, values, false);
    cursor_crossing_enter();
    state->mouse_report_active = false;
    cursor_crossing_exit();
    return direction;
}

enum screen_pos_e process_mouse_position(device_t *state, mouse_values_t *values) {
    cursor_crossing_enter();
    state->mouse_report_active = true;
    cursor_crossing_exit();
    const enum screen_pos_e direction = update_mouse_position_internal(state, values, true);
    cursor_crossing_enter();
    state->mouse_report_active = false;
    cursor_crossing_exit();
    return direction;
}

/* When nothing places it (no helper, or a legacy crossing that sends no
 * PLACE), an arriving cursor is on the screen the OS put it on: os_screen,
 * the one it was left on (macOS), or the main one (Windows, as the source
 * park is absolute). Walk it from there to `screen` (#310), along the middle
 * of each edge, where screens that are not level still touch; `travel` is
 * the direction the cursor crossed the seam in.
 * macOS takes every step as a walk; its next absolute report on the
 * new screen then puts the cursor at the entry point.
 * Windows sends every absolute report to its main screen, so after the
 * first step each one is a relative move of one screen (or a push past the
 * far edge of the chain's last screen). Relative moves then bring the
 * cursor back toward the entry point along the seam, and push it onto the
 * edge it came in by. The board's pointer follows the counts sent. */
static void walk_to_arrival_screen(device_t *state, const output_t *target,
                                   uint8_t os_screen, uint8_t screen, int travel) {
    if (target->os == WINDOWS)
        os_screen = 1;
    else if (target->os != MACOS)
        return;
    if (os_screen == screen)
        return;
    const int steps = os_screen < screen ? screen - os_screen : os_screen - screen;
    const int direction = os_screen < screen
                              ? target->chain_direction
                              : dh_opposite_direction((dh_direction_t)target->chain_direction);
    const dh_mouse_coordinates_t middle = {MAX_SCREEN_COORD / 2, MAX_SCREEN_COORD / 2};
    walk_one_screen(state, middle, direction);
    if (target->os == MACOS) {
        for (int step = 1; step < steps; step++)
            walk_one_screen(state, middle, direction);
        return;
    }
    const dh_mouse_coordinates_t entry = {.x = state->pointer_x, .y = state->pointer_y};
    const bool chain_vertical = dh_direction_is_vertical((dh_direction_t)direction);
    const int speed = walk_speed(target, direction);
    const int32_t chain_pixels = dh_screen_pixels(target, chain_vertical, screen);
    /* One screen, rounded up; without Windows' maths, within one report. */
    int32_t counts = chain_pixels
                         ? dh_windows_counts_for_pixels(chain_pixels, target->pointer_speed)
                         : (MAX_SCREEN_COORD + speed) / speed;
    if (!chain_pixels && counts > MAX_SCREEN_COORD)
        counts = MAX_SCREEN_COORD;
    dh_mouse_coordinates_t landed = walk_landing(state, target, screen, direction, middle);
    int32_t *chain_at = chain_vertical ? &landed.y : &landed.x;
    if (steps > 1 && screen == target->screen_count) {
        /* The last screen ends the chain: push past its far edge, twice
           over, and Windows stops the cursor there even at half speed. */
        (void)send_relative(state, target, screen, direction, 0, 2 * steps * counts);
        const dh_mouse_coordinates_t far = dh_mouse_edge_coordinates(
            (dh_direction_t)direction, middle, MIN_SCREEN_COORD, MAX_SCREEN_COORD);
        *chain_at = chain_vertical ? far.y : far.x;
    } else {
        /* ponytail: Enhance pointer precision breaks a middle screen's
           estimate; a helper places it exactly. */
        for (int step = 1; step < steps; step++)
            *chain_at = send_relative(state, target, screen, direction, *chain_at, counts);
        *chain_at = on_next_monitor(*chain_at);
    }
    state->pointer_x = (int16_t)landed.x;
    state->pointer_y = (int16_t)landed.y;

    /* Along the seam: back under where the cursor left the other computer.
       ponytail: exact only with Windows' maths saved (or Speed X / Y matching
       it) and Enhance pointer precision off; a helper places it exactly. */
    const bool seam_vertical = dh_direction_is_vertical((dh_direction_t)travel);
    const dh_direction_t along = seam_vertical ? DH_DIRECTION_RIGHT : DH_DIRECTION_BOTTOM;
    const int along_speed = walk_speed(target, along);
    const int32_t along_pixels = dh_screen_pixels(target, !seam_vertical, screen);
    int16_t *at = seam_vertical ? &state->pointer_x : &state->pointer_y;
    int distance = (seam_vertical ? entry.x : entry.y) - *at;
    if (dh_direction_is_vertical((dh_direction_t)direction) != seam_vertical) {
        /* Moving along the chain: where a screen of this computer lies past
           the edge ahead, go at most a third of the way there, so a Windows
           that moves up to three times the estimate (one fast report with
           Enhance pointer precision) still stays on this screen. */
        const bool forward = direction == DH_DIRECTION_RIGHT || direction == DH_DIRECTION_BOTTOM;
        const bool screen_past_end = screen < target->screen_count;
        const bool screen_below = forward || screen_past_end;   /* past MIN */
        const bool screen_above = !forward || screen_past_end;  /* past MAX */
        if (distance < 0 && screen_below && distance < -(*at - MIN_SCREEN_COORD) / 3)
            distance = -(*at - MIN_SCREEN_COORD) / 3;
        if (distance > 0 && screen_above && distance > (MAX_SCREEN_COORD - *at) / 3)
            distance = (MAX_SCREEN_COORD - *at) / 3;
    }
    int32_t back = distance / along_speed;
    if (along_pixels) {
        /* The counts that land nearest, with the part-pixel Windows keeps. */
        const int32_t pixels = (int32_t)((int64_t)(*at + distance) * along_pixels / (MAX_SCREEN_COORD + 1) -
                                         (int64_t)*at * along_pixels / (MAX_SCREEN_COORD + 1));
        back = dh_windows_counts_nearest(
            pixels, target->pointer_speed,
            state->windows_part_pixel[target - state->config.output][!seam_vertical]);
    }
    *at = (int16_t)send_relative(state, target, screen,
                                 back < 0 ? dh_opposite_direction(along) : along, *at,
                                 back < 0 ? -back : back);

    /* Across the seam: a walk along the seam left the cursor mid-screen.
       The entry edge faces the other computer, so no screen of this one is
       past it: push past it and Windows stops the cursor exactly there,
       whatever its speed. */
    if (dh_direction_is_vertical((dh_direction_t)direction) == seam_vertical)
        return;
    const int32_t across_pixels = dh_screen_pixels(target, seam_vertical, screen);
    int32_t past = across_pixels
                       ? dh_windows_counts_for_pixels(2 * across_pixels, target->pointer_speed)
                       : 2 * (MAX_SCREEN_COORD + 1) / walk_speed(target, travel);
    if (!across_pixels && past > MAX_SCREEN_COORD)
        past = MAX_SCREEN_COORD;
    (void)send_relative(state, target, screen, dh_opposite_direction((dh_direction_t)travel), 0,
                        past);
    if (seam_vertical)
        state->pointer_y = (int16_t)entry.y;
    else
        state->pointer_x = (int16_t)entry.x;
}

void cursor_placement_refused(device_t *state, uint8_t output, uint8_t reason) {
    bool stale = false;
    uint8_t screen = 0;
    uint8_t travel = DH_DIRECTION_NONE;
    cursor_crossing_enter();
    if (output <= OUTPUT_B) {
        cursor_placement_pending_t *pending =
            &state->cursor_placement_pending[output];
        screen = pending->screen;
        travel = pending->travel;
        if (state->active_output == output && pending->outstanding &&
            !pending->refusal_pending) {
            pending->refusal_pending = true;
            pending->reason = reason;
            if (pending->q0_readback && pending->readbacks_to_ignore < UINT8_MAX)
                pending->readbacks_to_ignore++;
            /* A failed chain placement must not let its position response
               overwrite the target screen before the Walk runs. */
            if (state->cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
                state->cursor_crossing.kind == CURSOR_CROSSING_CHAIN_PLACEMENT &&
                state->cursor_crossing.output == output)
                cursor_crossing_clear(state);
        } else
            stale = true;
    }
    cursor_crossing_exit();
    if (stale)
        cursor_trace_event(state, DH_CURSOR_TRACE_REFUSED, reason, output, screen,
                           travel, DH_CURSOR_TRACE_REFUSAL_STALE);
}

/* The caller holds the crossing lock and runs on core 1, where a Walk can
   emit relative reports safely. */
static void process_placement_refusals_locked(device_t *state) {
    for (uint8_t output = 0; output < NUM_SCREENS; output++) {
        cursor_placement_pending_t *pending =
            &state->cursor_placement_pending[output];
        if (!pending->refusal_pending)
            continue;
        const bool effective =
            state->active_output == output && pending->outstanding &&
            pending->screen >= 1 &&
            pending->screen <= state->config.output[output].screen_count;
        const uint8_t screen = pending->screen;
        const uint8_t travel = pending->travel;
        const uint8_t reason = pending->reason;
        pending->outstanding = false;
        pending->refusal_pending = false;
        pending->reason = 0;
        if (!effective)
            continue;
        output_t *target = &state->config.output[output];
        state->chain_place_pending = DH_DIRECTION_NONE;
        if (target->os == WINDOWS) {
            if (screen == 1) {
                mouse_report_t anchor = {
                    .x = state->pointer_x,
                    .y = state->pointer_y,
                    .mode = ABSOLUTE,
                    .buttons = state->mouse_buttons,
                };
                output_mouse_report(&anchor, state);
            }
            walk_to_arrival_screen(state, target, 1, screen, travel);
        }
        cursor_trace_event(state, DH_CURSOR_TRACE_REFUSED, reason, output, screen,
                           travel, DH_CURSOR_TRACE_REFUSAL_WALKED);
    }
}

/* The caller holds the crossing lock. */
static void cross_screen(device_t *state, int direction, bool source_resolved) {
    output_t *output = &state->config.output[state->active_output];
    const dh_mouse_transition_t transition = actionable_transition_for(
        state, output, (enum screen_pos_e)direction, state->mouse_buttons);
    if (transition != DH_MOUSE_TRANSITION_NONE)
        clear_placement_requests_locked(state);
    switch (transition) {
        case DH_MOUSE_TRANSITION_OUTPUT:
                /* Windows secondary monitors are relative, so their stored
                   coordinate is only an estimate. Resolve the seam only after
                   the source helper has reported the OS cursor position. */
                if (state->relative_mouse && !source_resolved &&
                    query_source_cursor_locked(state, direction, transition,
                                               CURSOR_CROSSING_SOURCE_REANCHOR))
                    break;
                output_t *target = &state->config.output[1 - state->active_output];
                const int along = dh_mouse_along_seam(
                    (dh_direction_t)direction,
                    (dh_mouse_coordinates_t){.x = state->pointer_x, .y = state->pointer_y});
                const uint16_t normalized = (uint16_t)(
                    ((uint32_t)along * DH_SEAM_POSITION_MAX + MAX_SCREEN_COORD / 2) /
                    MAX_SCREEN_COORD);
                dh_seam_entry_t mapped_entry;
                dh_seam_crossing_kind_t crossing = dh_seam_resolve_crossing(
                    output->seam_ranges, target->seam_ranges, (uint8_t)direction,
                    output->screen_index, output->screen_count, target->screen_count, normalized,
                    &mapped_entry);
                if (crossing == DH_SEAM_CROSSING_BLOCKED) {
                    const dh_mouse_coordinates_t edge = dh_mouse_edge_coordinates(
                        (dh_direction_t)direction,
                        (dh_mouse_coordinates_t){.x = state->pointer_x,
                                                 .y = state->pointer_y},
                        MIN_SCREEN_COORD, MAX_SCREEN_COORD);
                    state->pointer_x = (int16_t)edge.x;
                    state->pointer_y = (int16_t)edge.y;
                    break;
                }
                /* The screen the seam says this crossing lands on, before the
                   switch reads the target's screen: its remembered one is the
                   answer only when the seam names none. */
                const uint8_t landing = seam_target_screen(output, direction);
                if (landing != 0)
                    target->screen_index = landing;
                switch_to_another_pc(state, output, 1 - state->active_output, direction);
                state->output_arrival_guard = (uint8_t)dh_opposite_direction(
                    (dh_direction_t)direction);
                state->output_arrival_screen = target->screen_index;
                state->output_arrival_reverse = 0;
                cursor_trace_event(state, DH_CURSOR_TRACE_SWITCH, 0, 0, 0,
                                   (uint8_t)direction, (uint8_t)transition);
                const uint8_t os_screen = target->screen_index;
                const bool helper = channel_output_helper_present((uint8_t)target->number);
                if (crossing == DH_SEAM_CROSSING_MAPPED) {
                    const int entry = (int)(((uint32_t)mapped_entry.position * MAX_SCREEN_COORD +
                                             DH_SEAM_POSITION_MAX / 2) /
                                            DH_SEAM_POSITION_MAX);
                    if (dh_direction_is_vertical((dh_direction_t)direction))
                        state->pointer_x = (int16_t)entry;
                    else
                        state->pointer_y = (int16_t)entry;
                    if (!select_cursor_screen(state, (uint8_t)target->number,
                                              mapped_entry.screen_index))
                        break;
                    state->output_arrival_screen = mapped_entry.screen_index;
                    if (helper) {
                        /* The edge the cursor comes out on is the one facing
                           the crossing, not the first seam the target happens
                           to have: with two seams those differ. */
                        request_placement_locked(
                            state, (uint8_t)target->number, mapped_entry.screen_index,
                            target->chain_direction,
                            (uint8_t)dh_opposite_direction((dh_direction_t)direction),
                            mapped_entry.position);
                        /* The helper puts a relative Windows cursor on pixel
                           dh_place_along() of the edge; start the estimate
                           in that pixel, not the one next to it (#323). */
                        const bool seam_vertical =
                            dh_direction_is_vertical((dh_direction_t)direction);
                        const int32_t span =
                            dh_screen_pixels(target, !seam_vertical, mapped_entry.screen_index);
                        if (state->relative_mouse && span) {
                            const int32_t px = dh_place_along(mapped_entry.position, span);
                            const int16_t units = (int16_t)(
                                (px * (MAX_SCREEN_COORD + 1) + span - 1) / span);
                            *(seam_vertical ? &state->pointer_x : &state->pointer_y) = units;
                        }
                        cursor_trace_event(state, DH_CURSOR_TRACE_PLACE, 0, 0, 0,
                                           (uint8_t)direction, (uint8_t)transition);
                    }
                }
                /* A legacy crossing keeps the remembered screen and sends no
                   PLACE, so it walks even with a helper; for macOS that is
                   a walk of no steps, as its cursor never left that screen. */
                if (!helper || crossing != DH_SEAM_CROSSING_MAPPED)
                    walk_to_arrival_screen(state, target, os_screen, target->screen_index,
                                           direction);
            break;
        case DH_MOUSE_TRANSITION_CHAIN_BACK:
        case DH_MOUSE_TRANSITION_CHAIN_FORWARD:
            if (output->os == WINDOWS && state->relative_mouse && !source_resolved &&
                query_source_cursor_locked(state, direction, transition,
                                           CURSOR_CROSSING_CHAIN_REANCHOR))
                break;
            if (output->os == MACOS) {
                const uint8_t target_screen = dh_mouse_next_screen_index(
                    transition, output->screen_index);
                const int along = dh_mouse_along_seam(
                    (dh_direction_t)direction,
                    (dh_mouse_coordinates_t){.x = state->pointer_x,
                                             .y = state->pointer_y});
                /* Where the helper must put the cursor: the same distance
                   across the chain, as the board's own pointer takes it
                   (#313). Same size and level, it is `along` untouched. */
                const int kept = dh_screen_chain_keep(
                    output, output->screen_index, target_screen,
                    dh_direction_is_vertical((dh_direction_t)direction), along);
                const uint16_t normalized = (uint16_t)(
                    ((uint32_t)kept * DH_SEAM_POSITION_MAX + MAX_SCREEN_COORD / 2) /
                    MAX_SCREEN_COORD);
                const uint8_t query_id = next_cursor_query_id(state);
                state->cursor_crossing = (cursor_crossing_t){
                    .phase = CURSOR_CROSSING_WAITING,
                    .kind = CURSOR_CROSSING_MACOS_PLACEMENT,
                    .direction = (uint8_t)direction,
                    .output = state->active_output,
                    .query_id = query_id,
                    .target_screen = target_screen,
                    .target_position = normalized,
                    .started_us = time_us_32(),
                };
                if (request_correlated_placement_locked(
                        state, state->active_output, target_screen, output->chain_direction,
                        (uint8_t)dh_opposite_direction((dh_direction_t)direction),
                        normalized, query_id))
                    break;
                if (state->cursor_crossing.phase == CURSOR_CROSSING_WAITING &&
                    state->cursor_crossing.query_id == query_id)
                    cursor_crossing_clear(state);
            }
            switch_virtual_desktop(state, output,
                                  dh_mouse_next_screen_index(transition, output->screen_index),
                                  direction);
            cursor_trace_event(state, DH_CURSOR_TRACE_SWITCH, 0, 0, 0,
                               (uint8_t)direction, (uint8_t)transition);
            break;
        case DH_MOUSE_TRANSITION_NONE:
            break;
    }
}

/* The active output changed with no crossing: the output hotkey, on this
 * board or the peer. Windows takes the next absolute report on its main
 * screen, so that is where its cursor will be; macOS keeps the screen it was
 * left on. Either way relative mode follows that screen (#310). */
void cursor_output_switched(device_t *state) {
    cursor_crossing_enter();
    state->chain_place_pending = DH_DIRECTION_NONE;
    clear_placement_requests_locked(state);
    forget_screen_sync_confirmation_locked(state);
    const output_t *output = &state->config.output[state->active_output];
    (void)select_cursor_screen(state, state->active_output,
                               output->os == WINDOWS ? 1 : (uint8_t)output->screen_index);
    cursor_crossing_exit();
}

/* The caller holds the crossing lock, so the pending check and the crossing
   it permits cannot be split by a helper answer. */
static void do_screen_switch_locked(device_t *state, int direction) {
    state->chain_place_pending = DH_DIRECTION_NONE;
    /* A screen sync waiting for its answer, or cancelled without moving the
       screen, is not a crossing in flight: a push that does cross then must
       not be swallowed. Only an answered sync whose replay is still owed is
       held, until mouse_crossing_task has completed it. */
    const bool screen_sync_replay =
        state->cursor_crossing.kind == CURSOR_CROSSING_SCREEN_SYNC &&
        state->cursor_crossing.phase == CURSOR_CROSSING_REANCHORED;
    const bool pending =
        state->cursor_crossing.phase != CURSOR_CROSSING_IDLE &&
        (state->cursor_crossing.kind != CURSOR_CROSSING_SCREEN_SYNC || screen_sync_replay);
    if (!pending)
        cross_screen(state, direction, false);
}

void do_screen_switch(device_t *state, int direction) {
    cursor_crossing_enter();
    do_screen_switch_locked(state, direction);
    cursor_crossing_exit();
}

void mouse_crossing_task(device_t *state, uint32_t now_us) {
    cursor_crossing_enter();
    process_placement_refusals_locked(state);
    cursor_crossing_t *crossing = &state->cursor_crossing;
    if (crossing->phase == CURSOR_CROSSING_IDLE) {
        cursor_crossing_exit();
        return;
    }
    if (state->active_output != crossing->output ||
        (crossing->kind == CURSOR_CROSSING_SOURCE_REANCHOR && state->mouse_buttons) ||
        state->switch_lock || state->gaming_mode) {
        const uint8_t query_id = crossing->query_id;
        const uint8_t direction = crossing->direction;
        cursor_crossing_clear(state);
        cursor_crossing_exit();
        cursor_trace_event(state, DH_CURSOR_TRACE_CANCEL, query_id, 0, 0, direction, 0);
        return;
    }
    if (crossing->phase == CURSOR_CROSSING_CANCELLED) {
        cursor_crossing_clear(state);
        cursor_crossing_exit();
        return;
    }
    if (crossing->phase == CURSOR_CROSSING_WAITING &&
        (crossing->kind == CURSOR_CROSSING_SOURCE_REANCHOR ||
         crossing->kind == CURSOR_CROSSING_CHAIN_REANCHOR ||
         crossing->kind == CURSOR_CROSSING_SCREEN_SYNC) &&
        !crossing->query_sent) {
        const uint8_t retry_output = crossing->output;
        const uint8_t retry_query_id = crossing->query_id;
        cursor_crossing_exit();
        const cursor_query_result_t retry_result =
            channel_query_cursor(retry_output, retry_query_id);
        cursor_crossing_enter();
        crossing = &state->cursor_crossing;
        if (crossing->phase != CURSOR_CROSSING_WAITING ||
            (crossing->kind != CURSOR_CROSSING_SOURCE_REANCHOR &&
             crossing->kind != CURSOR_CROSSING_CHAIN_REANCHOR &&
             crossing->kind != CURSOR_CROSSING_SCREEN_SYNC) ||
            crossing->output != retry_output || crossing->query_id != retry_query_id) {
            cursor_crossing_exit();
            return;
        }
        if (retry_result == CURSOR_QUERY_SENT) {
            crossing->query_sent = true;
            crossing->started_us = now_us;
        } else if (retry_result == CURSOR_QUERY_UNAVAILABLE) {
            crossing->phase = CURSOR_CROSSING_FALLBACK;
        }
    }
    bool timed_out = false;
    uint8_t timeout_query_id = 0;
    uint8_t timeout_direction = NONE;
    if (crossing->phase == CURSOR_CROSSING_WAITING &&
        (uint32_t)(now_us - crossing->started_us) >= CURSOR_REANCHOR_TIMEOUT_US) {
        crossing->phase = CURSOR_CROSSING_FALLBACK;
        timed_out = true;
        timeout_query_id = crossing->query_id;
        timeout_direction = crossing->direction;
    }
    if (crossing->phase == CURSOR_CROSSING_WAITING) {
        cursor_crossing_exit();
        return;
    }

    const uint8_t direction = crossing->direction;
    const cursor_crossing_kind_t kind = crossing->kind;
    const uint8_t target_screen = crossing->target_screen;
    const bool unconfirmed_chain = kind == CURSOR_CROSSING_CHAIN_REANCHOR && timed_out;
    if (kind == CURSOR_CROSSING_CHAIN_PLACEMENT) {
        cursor_crossing_clear(state);
        cursor_crossing_exit();
        if (timed_out)
            cursor_trace_event(state, DH_CURSOR_TRACE_TIMEOUT, timeout_query_id, 0, 0,
                               timeout_direction, DH_MOUSE_TRANSITION_NONE);
        return;
    }
    if (kind == CURSOR_CROSSING_MACOS_PLACEMENT &&
        crossing->phase == CURSOR_CROSSING_REANCHORED) {
        cursor_crossing_clear(state);
        cursor_crossing_exit();
        return;
    }
    /* A sync whose answer never came changes nothing: the push it was asked
       about crossed nothing and the screen it was meant to check is unproven. */
    if (kind == CURSOR_CROSSING_SCREEN_SYNC && crossing->phase == CURSOR_CROSSING_FALLBACK) {
        cursor_crossing_clear(state);
        cursor_crossing_exit();
        return;
    }
    /* Completion runs synchronously on core 1. Retire the query before emitting
       effects, without releasing the lock, so no position readback can land
       between retirement and the replay it is retiring for. */
    cursor_crossing_clear(state);
    if (timed_out)
        cursor_trace_event(state, DH_CURSOR_TRACE_TIMEOUT, timeout_query_id, 0, 0,
                           timeout_direction,
                           kind == CURSOR_CROSSING_CHAIN_REANCHOR
                               ? (uint8_t)actionable_transition_for(
                                     state, &state->config.output[state->active_output],
                                     (enum screen_pos_e)direction, state->mouse_buttons)
                               : DH_MOUSE_TRANSITION_OUTPUT);
    if (unconfirmed_chain) {
        cursor_crossing_exit();
        return;
    }
    if (kind == CURSOR_CROSSING_MACOS_PLACEMENT) {
        output_t *output = &state->config.output[state->active_output];
        switch_virtual_desktop(state, output, target_screen, direction);
    } else {
        cross_screen(state, direction, true);
    }
    cursor_crossing_exit();
}

void mouse_crossing_query_unavailable(device_t *state, uint8_t output, uint8_t query_id) {
    cursor_crossing_enter();
    cursor_crossing_t *crossing = &state->cursor_crossing;
    if (crossing->phase == CURSOR_CROSSING_WAITING && crossing->output == output &&
        crossing->query_id == query_id)
        crossing->phase = CURSOR_CROSSING_FALLBACK;
    cursor_crossing_exit();
}
