/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include <stddef.h>
#include <stdint.h>

#include "dh_channel_identity.h"
#include "dh_file_list.h"
#include "dh_frame.h"
#include "dh_helper.h"
#include "dh_seal.h"
#include "dh_version.h"
#include "dh_xfer.h"

size_t dh_rs_sizeof_helper(void) { return sizeof(dh_helper); }
size_t dh_rs_sizeof_helper_identity(void) { return sizeof(dh_helper_identity); }
size_t dh_rs_sizeof_helper_output(void) { return sizeof(dh_helper_output); }
size_t dh_rs_sizeof_helper_outputs(void) { return sizeof(dh_helper_outputs); }
size_t dh_rs_sizeof_pair(void) { return sizeof(dh_pair); }
size_t dh_rs_sizeof_session(void) { return sizeof(dh_session); }
size_t dh_rs_sizeof_seal_tx(void) { return sizeof(dh_seal_tx); }
size_t dh_rs_sizeof_seal_rx(void) { return sizeof(dh_seal_rx); }
size_t dh_rs_sizeof_xfer(void) { return sizeof(dh_xfer); }

size_t dh_rs_offsetof_identity_public_key(void) {
    return offsetof(dh_helper_identity, public_key);
}
size_t dh_rs_offsetof_identity_os(void) { return offsetof(dh_helper_identity, os); }
size_t dh_rs_offsetof_identity_ecdh(void) { return offsetof(dh_helper_identity, ecdh); }
size_t dh_rs_offsetof_output_bytes(void) { return offsetof(dh_helper_output, bytes); }
size_t dh_rs_offsetof_output_len(void) { return offsetof(dh_helper_output, len); }

uint8_t dh_rs_os_windows(void) { return (uint8_t)DH_OS_WINDOWS; }
uint16_t dh_rs_helper_version_major(void) { return (uint16_t)DH_HELPER_VERSION_MAJOR; }
uint16_t dh_rs_helper_version_minor(void) { return (uint16_t)DH_HELPER_VERSION_MINOR; }
uint16_t dh_rs_channel_vendor_id(void) { return (uint16_t)DH_CHANNEL_VENDOR_ID; }
uint16_t dh_rs_channel_product_id(void) { return (uint16_t)DH_CHANNEL_PRODUCT_ID; }
uint16_t dh_rs_channel_usage_page(void) { return (uint16_t)DH_CHANNEL_USAGE_PAGE; }
uint16_t dh_rs_channel_usage(void) { return (uint16_t)DH_CHANNEL_USAGE; }
uint16_t dh_rs_channel_config_api_usage(void) {
    return (uint16_t)DH_CHANNEL_CONFIG_API_USAGE;
}
uint16_t dh_rs_channel_config_usage(void) { return (uint16_t)DH_CHANNEL_CONFIG_USAGE; }
uint8_t dh_rs_report_size(void) { return (uint8_t)DH_REPORT_SIZE; }
uint8_t dh_rs_report_frame_start(void) { return (uint8_t)DH_REPORT_FRAME_START; }
uint8_t dh_rs_report_frame_continues(void) { return (uint8_t)DH_REPORT_FRAME_CONTINUES; }
uint8_t dh_rs_frame_pad(void) { return (uint8_t)DH_FRAME_PAD; }
bool dh_rs_msg_is_striped(uint8_t type) { return dh_msg_is_striped(type); }
uint8_t dh_rs_build_release(void) { return (uint8_t)DH_BUILD_RELEASE; }
uint16_t dh_rs_protocol_version(void) { return (uint16_t)DH_PROTO_VERSION; }
uint8_t dh_rs_session_channel_count(void) { return (uint8_t)DH_SESSION_CHANNEL_COUNT; }
uint8_t dh_rs_helper_frame_max(void) { return (uint8_t)DH_HELPER_FRAME_MAX; }
uint8_t dh_rs_helper_outputs_max(void) { return (uint8_t)DH_HELPER_OUTPUTS_MAX; }
uint8_t dh_rs_helper_state_count(void) { return (uint8_t)DH_HELPER_STATE_COUNT; }
uint8_t dh_rs_clip_may_send(void) { return (uint8_t)DH_CLIP_MAY_SEND; }
uint8_t dh_rs_clip_may_receive(void) { return (uint8_t)DH_CLIP_MAY_RECEIVE; }
uint8_t dh_rs_clip_cap_default_mb(void) { return (uint8_t)DH_CLIP_CAP_MB_DEFAULT; }
uint8_t dh_rs_clip_cap_max_mb(void) { return (uint8_t)DH_CLIP_CAP_MB_MAX; }
uint32_t dh_rs_clip_cap_bytes(uint8_t stored_mb) {
    return dh_clip_cap_bytes(stored_mb);
}
uint8_t dh_rs_seal_exchange_len(void) { return (uint8_t)DH_SEAL_EXCHANGE_LEN; }
uint16_t dh_rs_frame_max_payload(void) { return (uint16_t)DH_FRAME_MAX_PAYLOAD; }
uint8_t dh_rs_auth_prefix_len(void) { return (uint8_t)DH_FRAME_AUTH_PREFIX_SIZE; }
uint16_t dh_rs_file_list_encode_max(void) { return (uint16_t)dh_file_list_encode_max(); }

uint8_t dh_rs_helper_state(const dh_helper *helper) { return (uint8_t)helper->state; }
bool dh_rs_helper_have_negotiated(const dh_helper *helper) {
    return helper->have_negotiated;
}
uint8_t dh_rs_helper_negotiated_channel_count(const dh_helper *helper) {
    return helper->negotiated.channel_count;
}
uint16_t dh_rs_helper_negotiated_max_chunk(const dh_helper *helper) {
    return helper->negotiated.max_chunk;
}
uint8_t dh_rs_helper_negotiated_device_build(const dh_helper *helper) {
    return helper->negotiated.device_build;
}
bool dh_rs_helper_can_send_bulk(const dh_helper *helper) {
    return dh_helper_can_send_bulk(helper);
}
uint8_t dh_rs_helper_clip_flags(const dh_helper *helper) {
    return dh_helper_clip_flags(helper);
}
uint8_t dh_rs_helper_clip_cap_mb(const dh_helper *helper) {
    return dh_helper_clip_cap_mb(helper);
}
bool dh_rs_helper_may_send_clip(const dh_helper *helper) {
    return dh_helper_may_send_clip(helper);
}
bool dh_rs_helper_may_receive_clip(const dh_helper *helper) {
    return dh_helper_may_receive_clip(helper);
}
bool dh_rs_helper_device_drops(const dh_helper *helper, dh_device_drops *out) {
    return dh_helper_device_drops(helper, out);
}

bool dh_rs_pair_registered(const dh_pair *pair) { return dh_pair_registered(pair); }

bool dh_rs_session_present(const dh_session *session) { return session->present; }
uint8_t dh_rs_session_peer_os(const dh_session *session) { return session->peer_os; }
uint8_t dh_rs_session_negotiated_channel_count(const dh_session *session) {
    return session->channel_count;
}
uint16_t dh_rs_session_max_chunk(const dh_session *session) { return session->max_chunk; }
uint32_t dh_rs_session_sessions(const dh_session *session) { return session->sessions; }
bool dh_rs_session_needs_nonce(const dh_session *session) {
    return dh_session_needs_nonce(session);
}

bool dh_rs_seal_tx_offered(const dh_seal_tx *tx) { return tx->offered; }
bool dh_rs_seal_tx_live(const dh_seal_tx *tx) { return tx->live; }
bool dh_rs_seal_rx_live(const dh_seal_rx *rx) { return rx->live; }

bool dh_rs_xfer_is_sending(const dh_xfer *xfer) { return dh_xfer_is_sending(xfer); }
bool dh_rs_xfer_is_receiving(const dh_xfer *xfer) { return dh_xfer_is_receiving(xfer); }
bool dh_rs_xfer_rx_busy(const dh_xfer *xfer) { return dh_xfer_rx_busy(xfer); }
bool dh_rs_xfer_rx_is_held(const dh_xfer *xfer) { return dh_xfer_rx_is_held(xfer); }
bool dh_rs_xfer_rx_has_offer(const dh_xfer *xfer) { return dh_xfer_rx_has_offer(xfer); }
bool dh_rs_xfer_can_set_rx_buffer(const dh_xfer *xfer) {
    return dh_xfer_can_set_rx_buffer(xfer);
}
bool dh_rs_xfer_tx_awaiting_request(const dh_xfer *xfer) {
    return dh_xfer_tx_awaiting_request(xfer);
}
bool dh_rs_xfer_tx_awaiting_receipt(const dh_xfer *xfer) {
    return dh_xfer_tx_awaiting_receipt(xfer);
}
bool dh_rs_xfer_tx_streaming(const dh_xfer *xfer) { return dh_xfer_tx_streaming(xfer); }
uint8_t dh_rs_xfer_delivered_kind(const dh_xfer *xfer) {
    return dh_xfer_delivered_kind(xfer);
}
uint64_t dh_rs_xfer_delivered_len(const dh_xfer *xfer) {
    return dh_xfer_delivered_len(xfer);
}
const uint8_t *dh_rs_xfer_delivered_meta(const dh_xfer *xfer, uint16_t *len) {
    return dh_xfer_delivered_meta(xfer, len);
}
uint32_t dh_rs_xfer_rx_chunks(const dh_xfer *xfer) { return dh_xfer_rx_chunks(xfer); }
uint32_t dh_rs_xfer_rx_received(const dh_xfer *xfer) { return dh_xfer_rx_received(xfer); }
uint32_t dh_rs_xfer_tx_chunks(const dh_xfer *xfer) { return dh_xfer_tx_chunks(xfer); }
uint32_t dh_rs_xfer_tx_next_seq(const dh_xfer *xfer) { return dh_xfer_tx_next_seq(xfer); }
uint32_t dh_rs_xfer_tx_offer_retries(const dh_xfer *xfer) {
    return dh_xfer_tx_offer_retries(xfer);
}
uint32_t dh_rs_xfer_tx_retx_asked(const dh_xfer *xfer) {
    return dh_xfer_tx_retx_asked(xfer);
}
uint32_t dh_rs_xfer_tx_retx_sent(const dh_xfer *xfer) {
    return dh_xfer_tx_retx_sent(xfer);
}
uint32_t dh_rs_xfer_rx_retx_asked(const dh_xfer *xfer) {
    return dh_xfer_rx_retx_asked(xfer);
}
uint32_t dh_rs_xfer_rx_retx_answered(const dh_xfer *xfer) {
    return dh_xfer_rx_retx_answered(xfer);
}
uint32_t dh_rs_xfer_rx_offer_id(const dh_xfer *xfer) { return dh_xfer_rx_offer_id(xfer); }
uint32_t dh_rs_xfer_rx_duplicate_offers(const dh_xfer *xfer) {
    return dh_xfer_rx_duplicate_offers(xfer);
}
