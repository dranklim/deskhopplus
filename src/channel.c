/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The board's end of the helper channel (#45), its per-frame authentication
 * (#111) and its relay across the inter-board link (#47). See include/channel.h.
 */

#include "main.h"

#include <pico/critical_section.h>
#include <pico/rand.h>

#include "channel_lifecycle.h"
#include "dh_config_frame.h"
#include "host_image.h"
#include "dh_inq.h"
#include "dh_outq.h"
#include "dh_pair.h"
#include "dh_place.h"
#include "dh_relay.h"
#include "dh_session.h"
#include "dh_txq.h"

#ifdef DH_DEV_NO_AUTH
#define CHANNEL_BUILD_TYPE DH_BUILD_DEVELOPMENT
#else
#define CHANNEL_BUILD_TYPE DH_BUILD_RELEASE
#endif

static struct {
    channel_lifecycle lifecycle;
    /*
     * The outbound queue is written from both cores: core 0 in the pump, core
     * 1 in the inter-board packet handler. An interleaving there splices two
     * frames into one byte stream, which the helper reads as a framing error
     * and drops the session over.
     */
    critical_section_t out_lock;
    bool locked;

    /*
     * A configuration wipe waiting to be applied. Both wipe paths run on
     * core 1 — the chord arrives through the USB *host* stack
     * (tuh_hid_report_received_cb → process_keyboard_report), the peer
     * board's WIPE_CONFIG_MSG through the packet receiver — while the session
     * lives on core 0. So the wipe is recorded here and applied by
     * channel_task, keeping the session and the registration rewritten only on
     * core 0. Doing it inline would race a hello mid-answer and could leave the
     * session re-established against a registration the wipe had just erased,
     * which is the very defect this exists to close (#75).
     */
    volatile bool config_wiped;

    /* A pair chord press waiting to be applied, for the same reason and in
       the same way as config_wiped. */
    volatile bool pairing_window_requested;

    /*
     * Where the latest PLACE sent to this board's helper came from. False for
     * a placement this board asked for itself; true for one the peer board
     * relayed here. A refusal must go back to whichever board asked for it.
     * Protected by out_lock, like the outbound queue.
     */
    bool place_relayed;

} channel;

void channel_lifecycle_lock(void) {
    critical_section_enter_blocking(&channel.out_lock);
}

void channel_lifecycle_unlock(void) {
    critical_section_exit(&channel.out_lock);
}

static uint32_t channel_now_ms(void) {
    /*
     * Milliseconds off the 64-bit timer, so this counter uses the full uint32
     * range and wraps every ~49 days — which is what the session's wrap-safe
     * comparisons expect. time_us_32() / 1000 would not do: it spans only
     * 0..4,294,967 and jumps back to zero every ~72 minutes, and that
     * discontinuity reads as a difference of ~4.29e9 ms, marking a healthy
     * helper absent with no way back.
     */
    return to_ms_since_boot(get_absolute_time());
}

/*
 * Entropy for the two things this board must draw for itself: its identity
 * private key, once for the life of the board, and the session nonce in every
 * hello ack. pico_rand seeds from ring-oscillator jitter, the bus performance
 * counters and the board id.
 *
 * A guessable nonce would let a listener derive the session keys it is
 * otherwise locked out of, and a guessable private key would hand it the
 * board's identity outright — so this is the one place the whole posture rests
 * on something other than arithmetic.
 */
static void channel_random_bytes(uint8_t *out, size_t len) {
    for (size_t i = 0; i < len; i += sizeof(uint64_t)) {
        const uint64_t bits = get_rand_64();
        const size_t take = (len - i) < sizeof bits ? (len - i) : sizeof bits;
        memcpy(out + i, &bits, take);
    }
}

/*
 * The board's own key pair, read back or drawn and written once.
 *
 * Its sector is beside ADDR_CONFIG and part of neither the configuration nor
 * the running image, so a wipe, a firmware update and the peer propagation
 * that copies board A's image onto board B (#91) all leave it alone. An
 * identity inside the image would give both boards one identity —
 * src/include/flash_layout.h asserts the placement, tests/flash_layout_test.c
 * gates it.
 *
 * Generating costs ~134 ms (#110) and happens at boot, before the scheduler
 * starts, which is the only place on this board where that is free.
 */
static void channel_load_identity(device_t *state) {
    uint8_t private_key[DH_P256_PRIVATE_SIZE];

    if (load_identity(private_key) && dh_pair_set_identity(&channel.lifecycle.pair, private_key))
        return;

    /*
     * Bounded, because dh_pair_set_identity refuses 32 bytes that are not a
     * scalar in [1, n-1] and the honest answer to that is to draw again — but
     * a loop with no bound would spin for good against an entropy source that
     * had failed, and a board that boots without an identity can still be
     * flashed. Random bytes fail this about once in 2^32 draws.
     */
    for (int attempt = 0; attempt < 8; attempt++) {
        channel_random_bytes(private_key, sizeof private_key);
        if (!dh_pair_set_identity(&channel.lifecycle.pair, private_key))
            continue;
        save_identity(state, private_key);
        return;
    }
}

/* The registration this board holds, as stored. */
static void channel_load_registration(const device_t *state) {
    if (state->config.channel_paired)
        dh_pair_set_registration(&channel.lifecycle.pair, state->config.channel_helper_key_id,
                                 state->config.channel_shared_secret);
    else
        dh_pair_clear_registration(&channel.lifecycle.pair);
}

void channel_init(device_t *state) {
    if (!channel.locked) {
        critical_section_init(&channel.out_lock);
        channel.locked = true;
    }

    dh_session_init(&channel.lifecycle.session, CHANNEL_BUILD_TYPE);
    dh_pair_init(&channel.lifecycle.pair);

    /*
     * The one place the queues are built, and so the one place the drop totals
     * start from zero. Everything after this resets them and keeps the counts,
     * which is what makes "since this boot" true of all seven rather than four
     * (#142) — this runs once, from setup.c, at boot.
     *
     * dh_relay_rx_init is also the only call that installs the reassembly
     * buffer, which is why it belongs here and not in the reset beside it.
     */
    critical_section_enter_blocking(&channel.out_lock);
    for (uint8_t i = 0; i < DH_SESSION_CHANNEL_COUNT; ++i)
        dh_outq_init(channel_lifecycle_output(&channel.lifecycle, i));
    critical_section_exit(&channel.out_lock);
    dh_relay_tx_init(&channel.lifecycle.relay_tx);
    dh_relay_rx_init(&channel.lifecycle.relay_rx, channel.lifecycle.relay_rx_buf, sizeof channel.lifecycle.relay_rx_buf);
    dh_inq_init(&channel.lifecycle.inbound);

    channel_load_identity(state);
    channel_load_registration(state);
    channel_lifecycle_link_lost(&channel.lifecycle);
}

/*
 * The configuration was wiped, and the registration lived in it. Wiping is how
 * a user revokes a paired machine, so the registration has to go with the
 * flash sector rather than staying live in RAM until the next power-up — which
 * is what it did until #75, leaving the board happily authenticating a helper
 * against a secret that no longer existed anywhere, with nothing said about it
 * on any surface.
 *
 * The board's identity is not the wipe's to take. A wipe that changed who the
 * board is would make every helper report "this board changed" on a routine
 * action, which is a false alarm and a worse one than no alarm.
 *
 * Deferred to channel_task rather than done here: both wipe paths reach this
 * from core 1, and the session is core 0's. See config_wiped.
 */
void channel_config_wiped(void) {
    channel.config_wiped = true;
}

/*
 * The USB interface went away — a re-enumeration, a suspend, or the config
 * mode round trip. The connection goes with it, but an open pairing window
 * does not: the user pressed the chord and has a minute, and a bus reset in
 * the middle of it is not their doing and must not silently cost them the
 * window.
 */
void channel_link_lost(void) {
    channel_lifecycle_link_lost(&channel.lifecycle);
    critical_section_enter_blocking(&channel.out_lock);
    channel.place_relayed = false;
    critical_section_exit(&channel.out_lock);
    cursor_crossing_enter();
    for (uint8_t i = 0; i < NUM_SCREENS; ++i)
        global_state.ignore_readback[i] = 0;
    cursor_crossing_exit();
}

/* Both callers — the chord and the peer's PAIR_WINDOW_MSG — run on core 1,
   and the pairing state is core 0's. See pairing_window_requested. */
void channel_open_pairing_window(void) {
    channel.pairing_window_requested = true;
}

void channel_peer_board_heartbeat(bool helper_session) {
    channel_lifecycle_peer_board_heartbeat(&channel.lifecycle, helper_session);
}

bool channel_helper_present(void) {
    return channel.lifecycle.session.present;
}

bool channel_output_helper_present(uint8_t output) {
    return output == BOARD_ROLE ? channel_helper_present()
                                : channel.lifecycle.peer_board_session;
}

void channel_output_changed(uint8_t new_output) {
    channel_lifecycle_arrive(&channel.lifecycle, (uint8_t)BOARD_ROLE, new_output);
}

cursor_query_result_t channel_query_cursor(uint8_t output, uint8_t query_id) {
    if (output != BOARD_ROLE) {
        uart_packet_t packet = {
            .type = CURSOR_QUERY_MSG,
            .data = {output, query_id},
        };
        return queue_uart_packet(&packet, &global_state) ? CURSOR_QUERY_SENT
                                                         : CURSOR_QUERY_RETRY;
    }
    if (!channel_helper_present())
        return CURSOR_QUERY_UNAVAILABLE;
    critical_section_enter_blocking(&channel.out_lock);
    const bool accepted = channel.lifecycle.cursor_query_origin == CURSOR_QUERY_NONE;
    if (accepted) {
        channel.lifecycle.cursor_query_origin = CURSOR_QUERY_LOCAL;
        channel.lifecycle.cursor_query_id = query_id;
    }
    critical_section_exit(&channel.out_lock);
    return accepted ? CURSOR_QUERY_SENT : CURSOR_QUERY_RETRY;
}

void handle_cursor_query_msg(uart_packet_t *packet, device_t *state) {
    if (!channel_helper_present()) {
        uart_packet_t unavailable = {
            .type = CURSOR_QUERY_UNAVAILABLE_MSG,
            .data = {(uint8_t)BOARD_ROLE, packet->data[1]},
        };
        (void)queue_uart_packet(&unavailable, state);
        return;
    }
    critical_section_enter_blocking(&channel.out_lock);
    const bool accepted = channel.lifecycle.cursor_query_origin == CURSOR_QUERY_NONE;
    if (accepted) {
        channel.lifecycle.cursor_query_origin = CURSOR_QUERY_PEER;
        channel.lifecycle.cursor_query_id = packet->data[1];
    }
    critical_section_exit(&channel.out_lock);
    if (!accepted) {
        uart_packet_t unavailable = {
            .type = CURSOR_QUERY_UNAVAILABLE_MSG,
            .data = {(uint8_t)BOARD_ROLE, packet->data[1]},
        };
        (void)queue_uart_packet(&unavailable, state);
    }
}

static bool channel_place_local(uint8_t screen, uint8_t chain, uint8_t border,
                                uint16_t position, uint8_t query_id, bool relayed) {
    const dh_place place = {
        .chain_index = screen,
        .chain_direction = chain,
        .border_direction = border,
        .entry_position = position,
    };
    uint8_t body[DH_PLACE_BODY_SIZE];
    if (!dh_place_encode(&place, body, sizeof body))
        return false;
    critical_section_enter_blocking(&channel.out_lock);
    channel.place_relayed = relayed;
    critical_section_exit(&channel.out_lock);
    return channel_lifecycle_owe_place(&channel.lifecycle, body, query_id, channel_now_ms());
}

static bool channel_send_relayed_place(uint8_t screen, uint8_t chain, uint8_t border,
                                       uint16_t position, uint8_t query_id) {
    uart_packet_t packet = {
        .type = CURSOR_PLACE_MSG,
        .data = {screen, chain, border},
    };
    packet.data16[2] = position;
    packet.data[7] = query_id;
    return queue_uart_packet(&packet, &global_state);
}

static void channel_place_cursor_impl(uint8_t output, uint8_t screen, uint8_t chain,
                                      uint8_t border, uint16_t position, bool relayed) {
    if (output != BOARD_ROLE) {
        (void)channel_send_relayed_place(screen, chain, border, position, 0);
        return;
    }
    if (!channel_helper_present())
        return;
    (void)channel_place_local(screen, chain, border, position, 0, relayed);
}

static bool channel_place_cursor_correlated_impl(uint8_t output, uint8_t screen, uint8_t chain,
                                                  uint8_t border, uint16_t position,
                                                  uint8_t query_id, bool relayed) {
    if (query_id == 0)
        return false;
    if (output != BOARD_ROLE)
        return channel_send_relayed_place(screen, chain, border, position, query_id);
    if (!channel_helper_present())
        return false;
    return channel_place_local(screen, chain, border, position, query_id, relayed);
}

void channel_place_cursor(uint8_t output, uint8_t screen, uint8_t chain, uint8_t border,
                          uint16_t position) {
    channel_place_cursor_impl(output, screen, chain, border, position, false);
}

bool channel_place_cursor_correlated(uint8_t output, uint8_t screen, uint8_t chain,
                                     uint8_t border, uint16_t position, uint8_t query_id) {
    return channel_place_cursor_correlated_impl(output, screen, chain, border, position,
                                                query_id, false);
}

void channel_place_cursor_relayed(uint8_t output, uint8_t screen, uint8_t chain,
                                  uint8_t border, uint16_t position) {
    channel_place_cursor_impl(output, screen, chain, border, position, true);
}

bool channel_place_cursor_correlated_relayed(uint8_t output, uint8_t screen, uint8_t chain,
                                             uint8_t border, uint16_t position,
                                             uint8_t query_id) {
    return channel_place_cursor_correlated_impl(output, screen, chain, border, position,
                                                query_id, true);
}

/*
 * One HID OUT report, copied and nothing more.
 *
 * Every decision this channel makes used to happen here, inside a TinyUSB
 * callback on core 0's main stack — 2 KB inside a 4 KB SCRATCH_Y whose
 * neighbour is core 1's stack. v2 puts cryptography behind those decisions: an
 * ECDH at pairing wants ~700 bytes of stack and 133 ms of wall clock (#110),
 * and every frame carries a tag to verify. Neither belongs at the bottom of a
 * callback that TinyUSB has already spent stack reaching. So the report is
 * queued and channel_task does the work, on the shallow stack of the
 * scheduler's own loop.
 */
void channel_receive_report(uint8_t index, const uint8_t *buffer, uint16_t bufsize) {
    channel_lifecycle_receive_channel_report(&channel.lifecycle, index, buffer, bufsize);
}

/* The helper said its computer went to sleep or woke (#293). Sleep sync
   counts it like a USB suspend. The trace keeps it (#296). */
void channel_lifecycle_host_sleep(void *context, bool asleep) {
    device_t *state = context;
    /* The helper repeats its sleep state on every frame it sends. Recorded
       each time, it fills the 64-record trace ring in a few seconds and
       pushes the cursor decisions out of it — the things the trace exists
       for. Only a change is worth a record. */
    if (state->sleep_sync.helper_asleep == asleep)
        return;
    dh_sleep_sync_helper_says(&state->sleep_sync, asleep);
    sleep_sync_trace(state, DH_SLEEP_SYNC_TRACE_HELPER_SAYS, asleep, time_us_64());
}

/* What a field map entry is, as the config rules want it: the id, whether it
   may be written, how long it is in `global_state`, and where. */
static void config_field_of(const field_map_t *map, dh_cfg_field *field) {
    field->id = (uint8_t)map->idx;
    field->readonly = map->readonly != 0;
    field->len = (uint8_t)map->len;
    field->offset = map->offset;
}

/* Both boards keep the whole pair's config: every set the config page makes it
   sends to both, so a setting written over the session has to reach the peer
   board too, or the two copies of the same number drift apart and the crossing
   maths runs on one of them per board. */
static void config_mirror_set(uint8_t id, const uint8_t value[DH_CFG_VALUE_SLOT], uint8_t len) {
    /* An inter-board packet holds eight bytes and the id takes one: no field in
       the map is longer than seven (api_field_map's longest is a keymap chunk),
       and one that somehow were would be beyond what this link can carry. */
    if (len > PACKET_DATA_LENGTH - 1)
        return;
    uint8_t payload[PACKET_DATA_LENGTH];
    payload[0] = id;
    memcpy(payload + 1, value, len);
    (void)queue_packet(payload, SET_VAL_MSG, (uint8_t)(1u + len));
}

static void config_reply(uint8_t type, const uint8_t *body, size_t len) {
    (void)channel_lifecycle_emit_config(&channel.lifecycle, type, body, len, channel_now_ms());
}

/*
 * One config field, asked or written over the helper session.
 *
 * This is the same two verbs the config page has always used, arriving on the
 * authenticated session instead of the vendor HID slot that only answers in
 * config mode — so the chord, the reboot, the mounted drive and the browser
 * stop being part of changing a setting. The field map is the page's own, so a
 * page served by the helper addresses fields by the ids it already renders.
 *
 * Runs on channel_task, inside the drain of the report the frame arrived in.
 * channel_lifecycle_emit_config queues and returns; save_config writes flash the
 * way the config page's own Save does, in the main loop, which is what this is.
 */
void channel_lifecycle_config_frame(void *context, uint8_t type, const uint8_t *body, size_t len) {
    device_t *state = context;
    (void)state;
    uint8_t reply[DH_CFG_VALUE_BODY_SIZE];

    if (type == DH_MSG_CFG_GET) {
        uint8_t id = 0;
        if (!dh_cfg_get_decode(body, len, &id))
            return; /* malformed: there is no id to answer about */
        const field_map_t *map = get_field_map_entry(id);
        dh_cfg_field field;
        if (map != NULL)
            config_field_of(map, &field);
        uint8_t value[DH_CFG_VALUE_SLOT];
        const dh_cfg_status status = dh_cfg_read(id, map != NULL ? &field : NULL,
                                                 (const uint8_t *)&global_state, value);
        if (dh_cfg_value_encode(id, status, value, reply, sizeof reply))
            config_reply(DH_MSG_CFG_VALUE, reply, sizeof reply);
        return;
    }

    if (type == DH_MSG_CFG_SET) {
        dh_cfg_item item;
        if (!dh_cfg_set_decode(body, len, &item))
            return;
        const field_map_t *map = get_field_map_entry(item.id);
        dh_cfg_field field;
        if (map != NULL)
            config_field_of(map, &field);
        const dh_cfg_status status = dh_cfg_write(&item, map != NULL ? &field : NULL,
                                                  (uint8_t *)&global_state);
        if (status == DH_CFG_OK)
            config_mirror_set(item.id, item.value, map->len);
        if (dh_cfg_ack_encode(item.id, status, reply, sizeof reply))
            config_reply(DH_MSG_CFG_SET_ACK, reply, 2);
        return;
    }

    if (type == DH_MSG_CFG_SAVE) {
        /* The config page's Save refuses the same table: a hotkey table that
           cannot be read is not one to store. */
        dh_cfg_status status = DH_CFG_ERR_REFUSED;
        if (dh_hotkey_table_is_valid(state->config.hotkeys, DH_HOTKEY_ACTION_COUNT)) {
            prepare_hotkeys(state->config.hotkeys);
            save_config(state);
            /* The peer board stores its own copy of the same settings. */
            const uint8_t none = 0;
            (void)queue_packet(&none, SAVE_CONFIG_MSG, 0);
            status = DH_CFG_OK;
        }
        if (dh_cfg_save_ack_encode(status, reply, sizeof reply))
            config_reply(DH_MSG_CFG_SAVE_ACK, reply, 1);
        return;
    }

    if (type == DH_MSG_CFG_SERVICE) {
        /* The four service buttons are vendor packets, and the board only takes
           those in config mode — which a helper session is not in. The same four
           over the session the page is already on, asked by a byte and answered
           with the status word the field frames use. */
        uint8_t service = 0;
        dh_cfg_status status = DH_CFG_ERR_BAD_LENGTH;
        if (dh_cfg_service_decode(body, len, &service)) {
            const uint8_t none = 0;
            status = DH_CFG_OK;
            switch (service) {
            case DH_CFG_SERVICE_BLINK:
                blink_led(state);
                break;
            case DH_CFG_SERVICE_BLINK_BOTH:
                blink_led(state);
                (void)queue_packet(&none, FLASH_LED_MSG, 0);
                break;
            case DH_CFG_SERVICE_BOOTSEL:
                /* Both boards enter the bootloader, the way the drive's page
                   does it with its proxy packet: the pair is flashed one after
                   the other, and one board in BOOTSEL is a pair half-flashed. */
                request_bootsel(state);
                (void)queue_packet(&none, FIRMWARE_UPGRADE_MSG, 0);
                break;
            case DH_CFG_SERVICE_WIPE:
                /* Answered first: the erase takes the registration this session
                   is keyed on, so there is nothing left to answer with after. */
                if (dh_cfg_service_ack_encode(DH_CFG_OK, reply, sizeof reply))
                    config_reply(DH_MSG_CFG_SERVICE_ACK, reply, 1);
                wipe_config_from_host(state);
                return;
            default:
                status = DH_CFG_ERR_UNKNOWN_FIELD;
                break;
            }
        }
        if (dh_cfg_service_ack_encode(status, reply, sizeof reply))
            config_reply(DH_MSG_CFG_SERVICE_ACK, reply, 1);
        return;
    }

    if (type == DH_MSG_CFG_IMAGE) {
        /* The image the helper was handed, page by page (0x1C / 0x1D). The
           answer carries the offset the board is now at, so the helper stays in
           step without a timeout of its own. */
        host_image_answer answer;
        host_image_frame(state, body, len, &answer);
        if (dh_cfg_image_ack_encode(answer.kind, answer.offset, answer.status, reply, sizeof reply))
            config_reply(DH_MSG_CFG_IMAGE_ACK, reply, DH_CFG_IMAGE_ACK_BODY_SIZE);
        return;
    }

    if (type == DH_MSG_CFG_TRACE) {
        /* The cursor trace, which the drive's page reads one six-byte half at a
           time through the vendor slot. Nothing to answer (an index past the
           trace, a half past the first) is dropped, the way a GET with no id is. */
        uint8_t index = 0, half = 0;
        if (!dh_cfg_trace_decode(body, len, &index, &half))
            return;
        uint8_t answer[DH_CFG_TRACE_ACK_BODY_SIZE];
        if (!cursor_trace_answer(index, half, answer))
            return;
        if (dh_cfg_trace_ack_encode(answer, reply, sizeof reply))
            config_reply(DH_MSG_CFG_TRACE_ACK, reply, DH_CFG_TRACE_ACK_BODY_SIZE);
        return;
    }
}

/* An authenticated position response, applied to this board's cursor state. */
void channel_lifecycle_position(void *context, const uint8_t *body, size_t body_len) {
    device_t *state = context;
    dh_position position;
    /* A response can arrive after the user has already crossed back.
       It describes this board's output, so applying it while the peer
       is active would rewind the global pointer to stale coordinates. */
    if (state->active_output != BOARD_ROLE ||
        !dh_position_decode(body, body_len, &position) || position.chain_index == 0 ||
        position.chain_index > state->config.output[BOARD_ROLE].screen_count)
        return;
    const int16_t pointer_x = (int16_t)(
        ((uint32_t)position.x * MAX_SCREEN_COORD + 32767u) / DH_SEAM_POSITION_MAX);
    const int16_t pointer_y = (int16_t)(
        ((uint32_t)position.y * MAX_SCREEN_COORD + 32767u) / DH_SEAM_POSITION_MAX);
    const bool applied = apply_helper_cursor_position(
        state, BOARD_ROLE, position.chain_index, pointer_x, pointer_y,
        position.query_id);
    /* A nonzero query may have originated on the peer board. This
       board has no matching crossing state in that case, but it must
       still relay the correlated answer to the requester. */
    if (!applied && position.query_id == 0)
        return;
    uart_packet_t packet = {
        .type = CURSOR_POSITION_MSG,
        .data = {(uint8_t)BOARD_ROLE, position.chain_index},
    };
    packet.data16[1] = (uint16_t)pointer_x;
    packet.data16[2] = (uint16_t)pointer_y;
    packet.data[6] = position.query_id;
    (void)queue_uart_packet(&packet, state);
}

/* A placement this board's helper refused. If the peer board asked for it,
   send the refusal back over the inter-board link; otherwise handle it here,
   where the crossing state lives. The reason byte is ignored: the walk needs
   only the output and the arrival monitor the PLACE named (#324). */
void channel_lifecycle_place_refused(void *context) {
    device_t *state = context;
    critical_section_enter_blocking(&channel.out_lock);
    const bool relayed = channel.place_relayed;
    critical_section_exit(&channel.out_lock);
    if (relayed) {
        uart_packet_t packet = {
            .type = CURSOR_PLACE_REFUSED_MSG,
            .data = {(uint8_t)BOARD_ROLE},
        };
        (void)queue_uart_packet(&packet, state);
    } else {
        mouse_crossing_place_refused(state, (uint8_t)BOARD_ROLE);
    }
}

/* One inter-board packet of relayed frame, arriving from the peer board.
   Runs on core 1. */
void handle_channel_relay_msg(uart_packet_t *packet, device_t *state) {
    (void)state;

    dh_relay_packet relayed = {
        .kind = (packet->type == CHANNEL_START_MSG) ? DH_RELAY_PKT_START : DH_RELAY_PKT_DATA,
        .len = DH_RELAY_PAYLOAD,
    };
    memcpy(relayed.data, packet->data, DH_RELAY_PAYLOAD);

    dh_frame_view frame;
    if (dh_relay_rx_push(&channel.lifecycle.relay_rx, &relayed, &frame) != DH_RELAY_OK)
        return; /* incomplete, or a loss the reassembler has already counted */

    /* Refused when core 0 is more than a pump batch behind, or when the frame
       is longer than any a transfer completes with. Counted either way, and
       the receiving helper re-requests a chunk — but not an offer, a done or a
       credit, which is why the ring is sized to make this rare (dh_inq.h). */
    const size_t total = DH_FRAME_HEADER_SIZE + frame.hdr.len;
    if (!dh_inq_stage(&channel.lifecycle.inbound, frame.payload - DH_FRAME_HEADER_SIZE, (uint16_t)total))
        return;

    /* The published slot is what core 0 reads, so the bytes must be visible
       before it moves. Cortex-M0+ retires in order, but the compiler is under
       no such obligation. */
    __dmb();
    dh_inq_publish(&channel.lifecycle.inbound);
}

void channel_lifecycle_barrier(void) {
    __dmb();
}

bool channel_lifecycle_send_relay(const dh_relay_packet *packet) {
    const enum packet_type_e type =
        packet->kind == DH_RELAY_PKT_START ? CHANNEL_START_MSG : CHANNEL_DATA_MSG;
    return queue_packet(packet->data, type, DH_RELAY_PAYLOAD);
}

/* One report's worth of whatever is owed to this board's helper. */
static void channel_pump_out(uint8_t index) {
    if (global_state.config_mode_active && index != 0)
        return;

    const uint8_t instance = global_state.config_mode_active ? ITF_NUM_HID_CHANNEL_1
                                                              : ITF_NUM_HID_VENDOR + index;
    if (!tud_hid_n_ready(instance))
        return;

    uint8_t report[CHANNEL_REPORT_SIZE];
    dh_outq_view owed;
    uint16_t take = 0;

    critical_section_enter_blocking(&channel.out_lock);
    if (dh_outq_peek(channel_lifecycle_output(&channel.lifecycle, index), &owed)) {
        take = owed.remaining < DH_REPORT_STREAM_SIZE ? owed.remaining : DH_REPORT_STREAM_SIZE;

        /* Byte 0 says whether a frame starts here (ADR-0012) — the reader
           needs it to bridge a lost report. Then the stream, its tail padded:
           a report is a fixed 64 bytes with no length of its own, and
           DH_FRAME_PAD is what a decoder skips between frames. */
        memset(report, DH_FRAME_PAD, sizeof report);
        report[0] = owed.remaining == owed.total ? DH_REPORT_FRAME_START
                                                 : DH_REPORT_FRAME_CONTINUES;
        memcpy(report + 1, owed.at, take);
    }
    critical_section_exit(&channel.out_lock);

    if (take == 0)
        return;

    /* The lock is released across this call rather than held into TinyUSB, so
       the other core can still queue a frame here. Advancing the band the peek
       named — not whatever is owed by the time we return — is what makes that
       gap safe; a frame that arrived meanwhile simply waits its turn. */
    if (!tud_hid_n_report(instance, 0, report, CHANNEL_REPORT_SIZE))
        return; /* refused: the bytes stay owed rather than being lost */

    critical_section_enter_blocking(&channel.out_lock);
    dh_outq_advance(channel_lifecycle_output(&channel.lifecycle, index), &owed, take);
    critical_section_exit(&channel.out_lock);
}

void channel_lifecycle_update_config(void *context, uint32_t now) {
    device_t *state = context;
    (void)now;
    /*
     * What this board has dropped, published twice over.
     *
     * To the config API first (#52), where it was the only reader — and could
     * not be a useful one: the page is reachable only in config mode, config
     * mode is entered by rebooting, and these counters live in plain RAM. So
     * every reading was taken on a board that had just zeroed them, and three
     * sittings on #132 read that row of zeros as evidence the seams were
     * clean. Kept because the page is still the only reader on a board with no
     * helper paired, and because a since-boot number is honest as long as
     * whoever reads it knows the boot just happened.
     *
     * Then to the session, which is where the number is worth something
     * (#133): the helper is attached while the fault is happening, so it can
     * read these live, at the moment of a stall, with no reboot at all.
     *
     * Published every pass rather than on change: these are counters, and a
     * reader of one is asking what the total is now. The session decides for
     * itself whether a fresh reading is worth a frame.
     */
    uint64_t outq_refused = 0, outq_priority = 0, outq_bad_header = 0;
    critical_section_enter_blocking(&channel.out_lock);
    for (uint8_t i = 0; i < DH_SESSION_CHANNEL_COUNT; ++i) {
        const dh_outq *q = channel_lifecycle_output(&channel.lifecycle, i);
        outq_refused += q->refused;
        outq_priority += q->refused_priority;
        outq_bad_header += q->refused_bad_header;
    }
    critical_section_exit(&channel.out_lock);
    state->_channel_reports_dropped = channel.lifecycle.reports_dropped;
    state->_channel_inbound_dropped = channel.lifecycle.inbound.dropped;
    state->_channel_outq_refused = outq_refused > UINT32_MAX ? UINT32_MAX : (uint32_t)outq_refused;
    state->_channel_relay_dropped = channel.lifecycle.tx.dropped;
    state->_channel_relay_orphans = channel.lifecycle.relay_rx.orphans;
    state->_channel_relay_truncated = channel.lifecycle.relay_rx.truncated;
    state->_channel_relay_refused = channel.lifecycle.relay_tx.q.refused;

    const dh_device_drops drops = {
        .reports = channel.lifecycle.reports_dropped,
        .inbound = channel.lifecycle.inbound.dropped,
        .outq = state->_channel_outq_refused,
        .unsent = channel.lifecycle.tx.dropped,
        .orphans = channel.lifecycle.relay_rx.orphans,
        .truncated = channel.lifecycle.relay_rx.truncated,
        .relay_q = channel.lifecycle.relay_tx.q.refused,
        .reports_in = channel.lifecycle.reports_in,
        .frames_in = channel.lifecycle.session.frames_in,
        .frames_refused = channel.lifecycle.session.frames_refused,
        .outq_priority = outq_priority > UINT32_MAX ? UINT32_MAX : (uint32_t)outq_priority,
        .outq_bad_header = outq_bad_header > UINT32_MAX ? UINT32_MAX : (uint32_t)outq_bad_header,
    };
    dh_session_set_drops(&channel.lifecycle.session, &drops);

    /*
     * The clipboard's two direction toggles, as the two verbs this board's own
     * helper acts on (#52). Set every pass rather than watched for changes:
     * the session sends a frame only when the value it holds is no longer this
     * one, so a config page write takes effect on a live session without
     * anything here having to notice that a setting moved.
     */
    dh_session_set_clip_policy(&channel.lifecycle.session,
                               dh_clip_policy_for(state->board_role,
                                                  state->config.clip_block_a_to_b != 0,
                                                  state->config.clip_block_b_to_a != 0),
                               state->config.clip_cap_mb);

}

void channel_task(device_t *state) {
    const uint32_t now = channel_now_ms();
    /* A refusal's post-placement readback is only ignored until its answer
       arrives. If the session ends first, the answer will never come; drop
       the debt so it cannot swallow the next session's first readback. */
    static bool helper_was_present;
    const bool helper_present = channel_helper_present();
    if (helper_was_present && !helper_present) {
        cursor_crossing_enter();
        for (uint8_t i = 0; i < NUM_SCREENS; ++i)
            state->ignore_readback[i] = 0;
        cursor_crossing_exit();
        critical_section_enter_blocking(&channel.out_lock);
        channel.place_relayed = false;
        critical_section_exit(&channel.out_lock);
    }
    helper_was_present = helper_present;
    if (channel.config_wiped) {
        channel.config_wiped = false;
        channel_lifecycle_config_wiped(&channel.lifecycle, now);
    }
    if (channel.pairing_window_requested) {
        channel.pairing_window_requested = false;
        channel_lifecycle_open_pairing_window(&channel.lifecycle, now);
    }
    if (dh_session_needs_nonce(&channel.lifecycle.session)) {
        uint8_t nonce[DH_NONCE_SIZE];
        channel_random_bytes(nonce, sizeof nonce);
        dh_session_stage_nonce(&channel.lifecycle.session, nonce);
    }
    channel_lifecycle_step(&channel.lifecycle, now, state);
    for (uint8_t i = 0; i < DH_SESSION_CHANNEL_COUNT; ++i)
        channel_pump_out(i);
}

void channel_lifecycle_save_registration(void *context) {
    device_t *state = context;
    memcpy(state->config.channel_helper_key_id, channel.lifecycle.pair.helper_key_id,
           sizeof state->config.channel_helper_key_id);
    memcpy(state->config.channel_shared_secret, channel.lifecycle.pair.shared_secret,
           sizeof state->config.channel_shared_secret);
    state->config.channel_paired = 1;
    save_config(state);
}

bool channel_lifecycle_query_unavailable(void *context, uint8_t query_id) {
    device_t *state = context;
    uart_packet_t unavailable = {
        .type = CURSOR_QUERY_UNAVAILABLE_MSG,
        .data = {(uint8_t)BOARD_ROLE, query_id},
    };
    return queue_uart_packet(&unavailable, state);
}
