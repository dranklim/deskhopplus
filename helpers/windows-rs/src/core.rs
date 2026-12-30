// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! FFI declarations for the shared C core.
//!
//! The declarations are intentionally kept in one module so callers never
//! depend on C ABI details directly.

use std::ffi::{c_char, c_void};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DhHelperIdentity {
    pub ctx: *mut c_void,
    pub public_key: [u8; 64],
    pub key_id: [u8; 8],
    pub os: u8,
    pub build_type: u8,
    pub ecdh: Option<unsafe extern "C" fn(*mut c_void, *const u8, *mut u8) -> bool>,
    pub entropy: Option<unsafe extern "C" fn(*mut c_void, *mut u8, usize)>,
}

const _: () = {
    assert!(std::mem::offset_of!(DhHelperIdentity, public_key) == 8);
    assert!(std::mem::offset_of!(DhHelperIdentity, os) == 80);
    assert!(std::mem::offset_of!(DhHelperIdentity, ecdh) == 88);
    assert!(std::mem::offset_of!(DhHelperIdentity, entropy) == 96);
};

// These sizes are pinned against the generated C probe in
// `tests/core_layout.rs`; keeping the opaque storage here avoids duplicating
// the large device state layout in Rust.
pub const DH_HELPER_SIZE: usize = 8696;
pub const DH_HELPER_OUTPUTS_SIZE: usize = 1552;
const DH_PAIR_STORAGE_SIZE: usize = 512;
const DH_SESSION_STORAGE_SIZE: usize = 4096;
const DH_SEAL_TX_STORAGE_SIZE: usize = 256;
const DH_SEAL_RX_STORAGE_SIZE: usize = 256;
const DH_XFER_STORAGE_SIZE: usize = 65_536;

#[repr(C, align(8))]
pub struct DhHelper {
    storage: [u8; DH_HELPER_SIZE],
}

impl Default for DhHelper {
    fn default() -> Self {
        Self {
            storage: [0; DH_HELPER_SIZE],
        }
    }
}

#[repr(C, align(8))]
pub struct DhHelperOutputs {
    storage: [u8; DH_HELPER_OUTPUTS_SIZE],
}

impl Default for DhHelperOutputs {
    fn default() -> Self {
        Self {
            storage: [0; DH_HELPER_OUTPUTS_SIZE],
        }
    }
}

#[repr(C, align(8))]
pub struct DhPair {
    storage: [u8; DH_PAIR_STORAGE_SIZE],
}

impl Default for DhPair {
    fn default() -> Self {
        Self {
            storage: [0; DH_PAIR_STORAGE_SIZE],
        }
    }
}

#[repr(C, align(8))]
pub struct DhSession {
    storage: [u8; DH_SESSION_STORAGE_SIZE],
}

impl Default for DhSession {
    fn default() -> Self {
        Self {
            storage: [0; DH_SESSION_STORAGE_SIZE],
        }
    }
}

#[repr(C, align(8))]
pub struct DhSealTx {
    storage: [u8; DH_SEAL_TX_STORAGE_SIZE],
}

impl Default for DhSealTx {
    fn default() -> Self {
        Self {
            storage: [0; DH_SEAL_TX_STORAGE_SIZE],
        }
    }
}

#[repr(C, align(8))]
pub struct DhSealRx {
    storage: [u8; DH_SEAL_RX_STORAGE_SIZE],
}

impl Default for DhSealRx {
    fn default() -> Self {
        Self {
            storage: [0; DH_SEAL_RX_STORAGE_SIZE],
        }
    }
}

#[repr(C, align(8))]
pub struct DhXfer {
    storage: [u8; DH_XFER_STORAGE_SIZE],
}

impl Default for DhXfer {
    fn default() -> Self {
        Self {
            storage: [0; DH_XFER_STORAGE_SIZE],
        }
    }
}

pub const DH_HELPER_OUT_STORE_BOARD_KEY: u8 = 0;
pub const DH_HELPER_OUT_OPEN_CHANNELS: u8 = 1;
pub const DH_HELPER_OUT_CLOSE_CHANNELS: u8 = 2;
pub const DH_HELPER_OUT_SEND: u8 = 3;
pub const DH_HELPER_OUT_STATE: u8 = 4;
pub const DH_HELPER_OUT_RETRY: u8 = 5;
pub const DH_HELPER_OUT_NOTE: u8 = 6;
pub const DH_HELPER_OUT_CLIP_POLICY: u8 = 7;

pub const DH_HELPER_OUTPUTS_MAX: usize = 16;
pub const DH_HELPER_FRAME_MAX: usize = 76;
pub const DH_HELPER_STATE_COUNT: u8 = 10;
pub const DH_REPORT_SIZE: usize = 64;
pub const DH_REPORT_STREAM_SIZE: usize = DH_REPORT_SIZE - 1;
pub const DH_REPORT_FRAME_CONTINUES: u8 = 0;
pub const DH_REPORT_FRAME_START: u8 = 1;
pub const DH_FRAME_HEADER_SIZE: usize = 4;
pub const DH_FRAME_MAX_SIZE: usize = DH_FRAME_HEADER_SIZE + DH_FRAME_MAX_PAYLOAD;
pub const DH_MSG_HELLO: u8 = 0x01;
pub const DH_MSG_DEVICE_HEARTBEAT: u8 = 0x06;
pub const DH_MSG_DEVICE_DROPS: u8 = 0x10;
pub const DH_MSG_PLACE: u8 = 0x20;
pub const DH_MSG_POS_QUERY: u8 = 0x21;
pub const DH_MSG_POS_RESPONSE: u8 = 0x22;
pub const DH_MSG_ARRIVAL: u8 = 0x23;
pub const DH_MSG_PEER_HELPER: u8 = 0x24;
pub const DH_MSG_PLACE_REFUSED: u8 = 0x25;
pub const DH_MSG_CLIP_OFFER: u8 = 0x30;
pub const DH_MSG_CLIP_REQUEST: u8 = 0x31;
pub const DH_MSG_CLIP_CHUNK: u8 = 0x32;
pub const DH_MSG_CLIP_DONE: u8 = 0x33;
pub const DH_MSG_CLIP_CANCEL: u8 = 0x34;
pub const DH_MSG_CLIP_RETRANSMIT: u8 = 0x35;
pub const DH_MSG_CLIP_CREDIT: u8 = 0x36;
pub const DH_MSG_SEAL_OFFER: u8 = 0x37;
pub const DH_MSG_SEAL_ACCEPT: u8 = 0x38;
pub const DH_MSG_SEAL_STALE: u8 = 0x39;
pub const DH_MSG_CLIP_RECEIVED: u8 = 0x3A;
pub const DH_MSG_CFG_GET: u8 = 0x12;
pub const DH_MSG_CFG_VALUE: u8 = 0x13;
pub const DH_MSG_CFG_SET: u8 = 0x14;
pub const DH_MSG_CFG_SET_ACK: u8 = 0x15;
pub const DH_MSG_CFG_SAVE: u8 = 0x16;
pub const DH_MSG_CFG_SAVE_ACK: u8 = 0x17;
pub const DH_MSG_CFG_SERVICE: u8 = 0x18;
pub const DH_MSG_CFG_SERVICE_ACK: u8 = 0x19;
pub const DH_MSG_CFG_TRACE: u8 = 0x1A;
pub const DH_MSG_CFG_TRACE_ACK: u8 = 0x1B;
pub const DH_MSG_CFG_IMAGE: u8 = 0x1C;
pub const DH_MSG_CFG_IMAGE_ACK: u8 = 0x1D;
pub const DH_MSG_HOST_SLEEP: u8 = 0x11;
pub const DH_CFG_VALUE_SLOT: usize = 8;
pub const DH_CFG_GET_BODY_SIZE: usize = 1;
pub const DH_CFG_SET_BODY_SIZE: usize = 1 + DH_CFG_VALUE_SLOT;
pub const DH_CFG_VALUE_BODY_SIZE: usize = 10;
pub const DH_CFG_SAVE_ACK_BODY_SIZE: usize = 1;
pub const DH_CFG_SERVICE_ACK_BODY_SIZE: usize = 1;
pub const DH_CFG_TRACE_BODY_SIZE: usize = 2;
pub const DH_CFG_TRACE_ACK_BODY_SIZE: usize = 8;
pub const DH_CFG_IMAGE_BEGIN_BODY_SIZE: usize = 5;
pub const DH_CFG_IMAGE_DATA_HEAD_SIZE: usize = 7;
pub const DH_CFG_IMAGE_KIND_BODY_SIZE: usize = 1;
pub const DH_CFG_IMAGE_ACK_BODY_SIZE: usize = 6;
pub const DH_CFG_IMAGE_PAGE: usize = 256;
pub const DH_CFG_IMAGE_KIND_BEGIN: u8 = 1;
pub const DH_CFG_IMAGE_KIND_DATA: u8 = 2;
pub const DH_CFG_IMAGE_KIND_FINISH: u8 = 3;
pub const DH_CLIP_MAY_SEND: u8 = 0x01;
pub const DH_CLIP_MAY_RECEIVE: u8 = 0x02;
pub const DH_XFER_ACT_SEND_OFFER: u8 = 0;
pub const DH_XFER_ACT_NEED_DATA: u8 = 1;
pub const DH_XFER_ACT_SEND_CHUNK: u8 = 2;
pub const DH_XFER_ACT_SEND_DONE: u8 = 3;
pub const DH_XFER_ACT_SEND_REQUEST: u8 = 4;
pub const DH_XFER_ACT_SEND_RETRANSMIT: u8 = 5;
pub const DH_XFER_ACT_SEND_CREDIT: u8 = 6;
pub const DH_XFER_ACT_SEND_CANCEL: u8 = 7;
pub const DH_XFER_ACT_DELIVERED: u8 = 8;
pub const DH_XFER_ACT_FAILED: u8 = 9;
pub const DH_XFER_ACT_SEND_OFFER_RETRY: u8 = 10;
pub const DH_XFER_ACT_PROTOCOL_ERROR: u8 = 11;
pub const DH_XFER_ACT_SEND_DONE_RETRY: u8 = 12;
pub const DH_XFER_ACT_SEND_RECEIVED: u8 = 13;
pub const DH_XFER_BATCH_MAX: usize = 16;
pub const DH_FRAME_MAX_PAYLOAD: usize = 4096;
pub const DH_FRAME_AUTH_PREFIX_SIZE: usize = 24;
pub const DH_SEAL_ERR_OK: i32 = 0;
pub const DH_SEAL_ERR_UNKNOWN_ID: i32 = -2;
pub const DH_SEAL_EXCHANGE_LEN: usize = 84;
pub const DH_FILE_LIST_MAX: usize = 64;
pub const DH_P256_PRIVATE_SIZE: usize = 32;
pub const DH_P256_PUBLIC_SIZE: usize = 64;
pub const DH_KEY_ID_SIZE: usize = 8;

pub fn channel_vendor_id() -> u16 {
    unsafe { dh_rs_channel_vendor_id() }
}

pub fn channel_product_id() -> u16 {
    unsafe { dh_rs_channel_product_id() }
}

pub fn channel_usage_page() -> u16 {
    unsafe { dh_rs_channel_usage_page() }
}

pub fn channel_usage() -> u16 {
    unsafe { dh_rs_channel_usage() }
}

pub fn channel_config_api_usage() -> u16 {
    unsafe { dh_rs_channel_config_api_usage() }
}

pub fn channel_config_usage() -> u16 {
    unsafe { dh_rs_channel_config_usage() }
}

pub fn report_frame_start() -> u8 {
    unsafe { dh_rs_report_frame_start() }
}

pub fn report_frame_continues() -> u8 {
    unsafe { dh_rs_report_frame_continues() }
}

pub fn frame_pad() -> u8 {
    unsafe { dh_rs_frame_pad() }
}

pub fn msg_is_striped(message_type: u8) -> bool {
    unsafe { dh_rs_msg_is_striped(message_type) }
}
pub const DH_DIRECTION_NONE: u8 = 0;
pub const DH_DIRECTION_LEFT: u8 = 1;
pub const DH_DIRECTION_RIGHT: u8 = 2;
pub const DH_DIRECTION_TOP: u8 = 4;
pub const DH_DIRECTION_BOTTOM: u8 = 5;
pub const DH_PLACE_BODY_SIZE: usize = 5;
pub const DH_PLACE_REFUSED_BODY_SIZE: usize = 1;
pub const DH_POS_QUERY_BODY_SIZE: usize = 1;
pub const DH_POSITION_BODY_SIZE: usize = 6;
pub const DH_PLACE_REFUSED_UNSPECIFIED: u8 = 0;
pub const DH_PLACE_REFUSED_HIGHER_INTEGRITY: u8 = 1;
pub const DH_PLACE_REFUSED_SECURE_DESKTOP: u8 = 2;
pub const DH_PLACE_REFUSED_UNKNOWN_MONITOR: u8 = 3;
pub const DH_PLACE_REFUSED_NOT_MOVED: u8 = 4;
pub const DH_BUNDLE_PART_TEXT: u8 = 0;
pub const DH_BUNDLE_PART_PNG: u8 = 1;
pub const DH_BUNDLE_PARTS_MAX: usize = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DhPlace {
    pub chain_index: u8,
    pub chain_direction: u8,
    pub border_direction: u8,
    pub entry_position: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DhPlaceRefusal {
    pub reason: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DhPosition {
    pub query_id: u8,
    pub chain_index: u8,
    pub x: u16,
    pub y: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DhCfgItem {
    pub id: u8,
    pub value: [u8; DH_CFG_VALUE_SLOT],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DhDisplayRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DhPlacePoint {
    pub x: i32,
    pub y: i32,
    pub display_index: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DhBundlePart {
    pub kind: u8,
    pub bytes: *const u8,
    pub len: u32,
}

impl Default for DhBundlePart {
    fn default() -> Self {
        Self {
            kind: 0,
            bytes: std::ptr::null(),
            len: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DhBundle {
    pub parts: [DhBundlePart; DH_BUNDLE_PARTS_MAX],
    pub count: u8,
}

impl Default for DhBundle {
    fn default() -> Self {
        Self {
            parts: [DhBundlePart::default(); DH_BUNDLE_PARTS_MAX],
            count: 0,
        }
    }
}

#[repr(C)]
pub struct DhHelperOutput {
    pub kind: u8,
    pub state: u8,
    pub note: u8,
    pub a: i32,
    pub b: i32,
    pub bytes: [u8; DH_HELPER_FRAME_MAX],
    pub len: usize,
}

#[repr(C)]
pub struct DhHelperOutputsHeaderProbe {
    pub count: usize,
    pub overflow: usize,
    pub items: [DhHelperOutput; DH_HELPER_OUTPUTS_MAX],
}

#[repr(C)]
pub struct DhHelperOutputsView {
    pub count: usize,
    pub overflow: usize,
    pub items: [DhHelperOutput; DH_HELPER_OUTPUTS_MAX],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DhDeviceDrops {
    pub reports: u32,
    pub inbound: u32,
    pub outq: u32,
    pub unsent: u32,
    pub orphans: u32,
    pub truncated: u32,
    pub relay_q: u32,
    pub frames_in: u32,
    pub reports_in: u32,
    pub frames_refused: u32,
    pub outq_priority: u32,
    pub outq_bad_header: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DhFrameHeader {
    pub kind: u8,
    pub flags: u8,
    pub len: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DhFrameView {
    pub hdr: DhFrameHeader,
    pub payload: *const u8,
}

#[repr(C)]
pub struct DhSealAead {
    pub ctx: *mut c_void,
    pub seal: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const u8,
            *const u8,
            *const u8,
            usize,
            *const u8,
            usize,
            *mut u8,
            *mut u8,
        ) -> bool,
    >,
    pub open: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const u8,
            *const u8,
            *const u8,
            usize,
            *const u8,
            usize,
            *const u8,
            *mut u8,
        ) -> bool,
    >,
}

#[repr(C)]
pub struct DhSealEntropy {
    pub ctx: *mut c_void,
    pub draw: Option<unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> bool>,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DhXferAction {
    pub kind: u8,
    pub reason: u8,
    pub credits: u16,
    pub id: u32,
    pub seq: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DhClipOffer {
    pub id: u32,
    pub kind: u8,
    pub total: u64,
    pub meta: *const u8,
    pub meta_len: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DhClipOfferHead {
    pub id: u32,
    pub seal_id: u32,
    pub seal_counter: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DhClipChunk {
    pub id: u32,
    pub seq: u32,
    pub crc32: u32,
    pub data: *const u8,
    pub data_len: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DhFileEntry {
    pub name: *const c_char,
    pub name_len: u16,
    pub size: u64,
}

#[repr(C)]
pub struct DhFileList {
    pub entries: [DhFileEntry; DH_FILE_LIST_MAX],
    pub count: u16,
    pub total: u64,
}

impl Default for DhFileList {
    fn default() -> Self {
        Self {
            entries: [DhFileEntry {
                name: std::ptr::null(),
                name_len: 0,
                size: 0,
            }; DH_FILE_LIST_MAX],
            count: 0,
            total: 0,
        }
    }
}

pub type PayloadFn = Option<unsafe extern "C" fn(*mut c_void, u8, *const u8, usize)>;

unsafe extern "C" {
    pub fn dh_rs_sizeof_helper() -> usize;
    pub fn dh_rs_sizeof_helper_identity() -> usize;
    pub fn dh_rs_sizeof_helper_output() -> usize;
    pub fn dh_rs_sizeof_helper_outputs() -> usize;
    pub fn dh_rs_sizeof_pair() -> usize;
    pub fn dh_rs_sizeof_session() -> usize;
    pub fn dh_rs_sizeof_seal_tx() -> usize;
    pub fn dh_rs_sizeof_seal_rx() -> usize;
    pub fn dh_rs_sizeof_xfer() -> usize;
    pub fn dh_rs_offsetof_identity_public_key() -> usize;
    pub fn dh_rs_offsetof_identity_os() -> usize;
    pub fn dh_rs_offsetof_identity_ecdh() -> usize;
    pub fn dh_rs_offsetof_output_bytes() -> usize;
    pub fn dh_rs_offsetof_output_len() -> usize;

    pub fn dh_rs_os_windows() -> u8;
    pub fn dh_rs_helper_version_major() -> u16;
    pub fn dh_rs_helper_version_minor() -> u16;
    pub fn dh_rs_channel_vendor_id() -> u16;
    pub fn dh_rs_channel_product_id() -> u16;
    pub fn dh_rs_channel_usage_page() -> u16;
    pub fn dh_rs_channel_usage() -> u16;
    pub fn dh_rs_channel_config_api_usage() -> u16;
    pub fn dh_rs_channel_config_usage() -> u16;
    pub fn dh_rs_report_size() -> u8;
    pub fn dh_rs_report_frame_start() -> u8;
    pub fn dh_rs_report_frame_continues() -> u8;
    pub fn dh_rs_frame_pad() -> u8;
    pub fn dh_rs_msg_is_striped(message_type: u8) -> bool;
    pub fn dh_rs_build_release() -> u8;
    pub fn dh_rs_protocol_version() -> u16;
    pub fn dh_rs_session_channel_count() -> u8;
    pub fn dh_rs_helper_frame_max() -> u8;
    pub fn dh_rs_helper_outputs_max() -> u8;
    pub fn dh_rs_helper_state_count() -> u8;
    pub fn dh_rs_clip_may_send() -> u8;
    pub fn dh_rs_clip_may_receive() -> u8;
    pub fn dh_rs_clip_cap_default_mb() -> u8;
    pub fn dh_rs_clip_cap_max_mb() -> u8;
    pub fn dh_rs_clip_cap_bytes(stored_mb: u8) -> u32;
    pub fn dh_rs_seal_exchange_len() -> u8;
    pub fn dh_rs_frame_max_payload() -> u16;
    pub fn dh_rs_auth_prefix_len() -> u8;
    pub fn dh_rs_file_list_encode_max() -> u16;
    pub fn dh_crc32(data: *const u8, len: usize) -> u32;
    pub fn dh_p256_public_from_private(private_key: *const u8, public_key: *mut u8) -> bool;
    pub fn dh_p256_public_valid(public_key: *const u8) -> bool;
    pub fn dh_p256_ecdh(
        private_key: *const u8,
        peer_public_key: *const u8,
        shared_secret: *mut u8,
    ) -> bool;
    pub fn dh_p256_key_id(public_key: *const u8, key_id: *mut u8);
    pub fn dh_place_encode(place: *const DhPlace, out: *mut u8, cap: usize) -> bool;
    pub fn dh_place_decode(body: *const u8, len: usize, place: *mut DhPlace) -> bool;
    pub fn dh_cfg_get_encode(id: u8, out: *mut u8, cap: usize) -> bool;
    pub fn dh_cfg_set_encode(item: *const DhCfgItem, out: *mut u8, cap: usize) -> bool;
    pub fn dh_cfg_value_decode(
        body: *const u8,
        len: usize,
        id: *mut u8,
        status: *mut i32,
        value: *mut u8,
    ) -> bool;
    pub fn dh_cfg_ack_decode(body: *const u8, len: usize, id: *mut u8, status: *mut i32) -> bool;
    pub fn dh_cfg_save_ack_decode(body: *const u8, len: usize, status: *mut i32) -> bool;
    pub fn dh_cfg_service_encode(service: u8, out: *mut u8, cap: usize) -> bool;
    pub fn dh_cfg_service_ack_decode(body: *const u8, len: usize, status: *mut i32) -> bool;
    pub fn dh_cfg_trace_encode(index: u8, half: u8, out: *mut u8, cap: usize) -> bool;
    pub fn dh_cfg_trace_ack_decode(body: *const u8, len: usize, answer: *mut u8) -> bool;
    pub fn dh_cfg_image_begin_encode(total: u32, out: *mut u8, cap: usize) -> bool;
    pub fn dh_cfg_image_data_encode(
        offset: u32,
        data: *const u8,
        data_len: u32,
        out: *mut u8,
        cap: usize,
    ) -> bool;
    pub fn dh_cfg_image_kind_encode(kind: u8, out: *mut u8, cap: usize) -> bool;
    pub fn dh_cfg_image_ack_decode(
        body: *const u8,
        len: usize,
        kind: *mut u8,
        offset: *mut u32,
        status: *mut i32,
    ) -> bool;
    pub fn dh_place_refusal_encode(
        refusal: *const DhPlaceRefusal,
        out: *mut u8,
        cap: usize,
    ) -> bool;
    pub fn dh_place_refusal_decode(
        body: *const u8,
        len: usize,
        refusal: *mut DhPlaceRefusal,
    ) -> bool;
    pub fn dh_position_encode(position: *const DhPosition, out: *mut u8, cap: usize) -> bool;
    pub fn dh_position_decode(body: *const u8, len: usize, position: *mut DhPosition) -> bool;
    pub fn dh_place_target(
        place: *const DhPlace,
        displays: *const DhDisplayRect,
        count: usize,
        primary_index: usize,
        point: *mut DhPlacePoint,
    ) -> bool;
    pub fn dh_bundle_packed_len(parts: *const DhBundlePart, count: u8) -> usize;
    pub fn dh_bundle_pack(parts: *const DhBundlePart, count: u8, out: *mut u8, cap: usize)
    -> usize;
    pub fn dh_bundle_unpack(payload: *const u8, len: usize, out: *mut DhBundle) -> bool;

    pub fn dh_rs_helper_state(helper: *const c_void) -> u8;
    pub fn dh_rs_helper_have_negotiated(helper: *const c_void) -> bool;
    pub fn dh_rs_helper_negotiated_channel_count(helper: *const c_void) -> u8;
    pub fn dh_rs_helper_negotiated_max_chunk(helper: *const c_void) -> u16;
    pub fn dh_rs_helper_negotiated_device_build(helper: *const c_void) -> u8;
    pub fn dh_rs_helper_can_send_bulk(helper: *const c_void) -> bool;
    pub fn dh_rs_helper_clip_flags(helper: *const c_void) -> u8;
    pub fn dh_rs_helper_clip_cap_mb(helper: *const c_void) -> u8;
    pub fn dh_rs_helper_may_send_clip(helper: *const c_void) -> bool;
    pub fn dh_rs_helper_may_receive_clip(helper: *const c_void) -> bool;
    pub fn dh_rs_helper_device_drops(helper: *const c_void, out: *mut DhDeviceDrops) -> bool;
    pub fn dh_rs_pair_registered(pair: *const c_void) -> bool;
    pub fn dh_rs_session_present(session: *const c_void) -> bool;
    pub fn dh_rs_session_peer_os(session: *const c_void) -> u8;
    pub fn dh_rs_session_negotiated_channel_count(session: *const c_void) -> u8;
    pub fn dh_rs_session_max_chunk(session: *const c_void) -> u16;
    pub fn dh_rs_session_sessions(session: *const c_void) -> u32;
    pub fn dh_rs_session_needs_nonce(session: *const c_void) -> bool;
    pub fn dh_rs_seal_tx_offered(tx: *const c_void) -> bool;
    pub fn dh_rs_seal_tx_live(tx: *const c_void) -> bool;
    pub fn dh_rs_seal_rx_live(rx: *const c_void) -> bool;
    pub fn dh_rs_xfer_is_sending(xfer: *const c_void) -> bool;
    pub fn dh_rs_xfer_is_receiving(xfer: *const c_void) -> bool;
    pub fn dh_rs_xfer_rx_busy(xfer: *const c_void) -> bool;
    pub fn dh_rs_xfer_rx_is_held(xfer: *const c_void) -> bool;
    pub fn dh_rs_xfer_rx_has_offer(xfer: *const c_void) -> bool;
    pub fn dh_rs_xfer_can_set_rx_buffer(xfer: *const c_void) -> bool;
    pub fn dh_rs_xfer_tx_awaiting_request(xfer: *const c_void) -> bool;
    pub fn dh_rs_xfer_tx_awaiting_receipt(xfer: *const c_void) -> bool;
    pub fn dh_rs_xfer_tx_streaming(xfer: *const c_void) -> bool;
    pub fn dh_rs_xfer_delivered_kind(xfer: *const c_void) -> u8;
    pub fn dh_rs_xfer_delivered_len(xfer: *const c_void) -> u64;
    pub fn dh_rs_xfer_delivered_meta(xfer: *const c_void, len: *mut u16) -> *const u8;
    pub fn dh_rs_xfer_rx_chunks(xfer: *const c_void) -> u32;
    pub fn dh_rs_xfer_rx_received(xfer: *const c_void) -> u32;
    pub fn dh_rs_xfer_tx_chunks(xfer: *const c_void) -> u32;
    pub fn dh_rs_xfer_tx_next_seq(xfer: *const c_void) -> u32;
    pub fn dh_rs_xfer_tx_offer_retries(xfer: *const c_void) -> u32;
    pub fn dh_rs_xfer_tx_retx_asked(xfer: *const c_void) -> u32;
    pub fn dh_rs_xfer_tx_retx_sent(xfer: *const c_void) -> u32;
    pub fn dh_rs_xfer_rx_retx_asked(xfer: *const c_void) -> u32;
    pub fn dh_rs_xfer_rx_retx_answered(xfer: *const c_void) -> u32;
    pub fn dh_rs_xfer_rx_offer_id(xfer: *const c_void) -> u32;
    pub fn dh_rs_xfer_rx_duplicate_offers(xfer: *const c_void) -> u32;

    pub fn dh_helper_outputs_reset(outputs: *mut c_void);
    pub fn dh_pair_init(pair: *mut c_void);
    pub fn dh_pair_set_identity(pair: *mut c_void, private_key: *const u8) -> bool;
    pub fn dh_pair_set_registration(pair: *mut c_void, key_id: *const u8, shared_secret: *const u8);
    pub fn dh_pair_open_window(pair: *mut c_void, now_ms: u32);
    pub fn dh_pair_tick(pair: *mut c_void, now_ms: u32);
    pub fn dh_session_init(session: *mut c_void, build_type: u8);
    pub fn dh_session_stage_nonce(session: *mut c_void, nonce: *const u8);
    pub fn dh_frame_encode(
        kind: u8,
        flags: u8,
        payload: *const u8,
        payload_len: usize,
        out: *mut u8,
        out_cap: usize,
        out_len: *mut usize,
    ) -> i32;
    pub fn dh_frame_decode(
        buf: *const u8,
        len: usize,
        out: *mut DhFrameView,
        consumed: *mut usize,
    ) -> i32;
    pub fn dh_session_on_frame(
        session: *mut c_void,
        pair: *mut c_void,
        frame: *const DhFrameView,
        now_ms: u32,
        out: *mut u8,
        out_cap: usize,
        out_len: *mut usize,
    ) -> i32;
    pub fn dh_session_emit_relayed(
        session: *mut c_void,
        frame: *const DhFrameView,
        out: *mut u8,
        out_cap: usize,
        out_len: *mut usize,
    ) -> i32;
    pub fn dh_session_note_sent(session: *mut c_void, now_ms: u32);
    pub fn dh_session_drop(session: *mut c_void);
    pub fn dh_seal_tx_init(tx: *mut c_void);
    pub fn dh_seal_rx_init(rx: *mut c_void);
    pub fn dh_seal_offer(
        tx: *mut c_void,
        entropy: *const DhSealEntropy,
        out: *mut u8,
        cap: usize,
        out_len: *mut usize,
    ) -> i32;
    pub fn dh_seal_accept(
        rx: *mut c_void,
        entropy: *const DhSealEntropy,
        body: *const u8,
        len: usize,
        out: *mut u8,
        cap: usize,
        out_len: *mut usize,
        fresh: *mut bool,
    ) -> i32;
    pub fn dh_seal_tx_accepted(tx: *mut c_void, body: *const u8, len: usize) -> i32;
    pub fn dh_seal_tx_stale(tx: *mut c_void, seal_id: u32) -> bool;
    pub fn dh_seal_encode_stale(seal_id: u32, out: *mut u8, cap: usize) -> i32;
    pub fn dh_seal_decode_stale(body: *const u8, len: usize, seal_id: *mut u32) -> bool;
    pub fn dh_seal_peek_id(frame_type: u8, body: *const u8, len: usize, seal_id: *mut u32) -> bool;
    pub fn dh_seal_encode_offer(
        tx: *mut c_void,
        aead: *const DhSealAead,
        offer: *const DhClipOffer,
        out: *mut u8,
        cap: usize,
        out_len: *mut usize,
    ) -> i32;
    pub fn dh_seal_encode_chunk(
        tx: *mut c_void,
        aead: *const DhSealAead,
        chunk: *const DhClipChunk,
        out: *mut u8,
        cap: usize,
        out_len: *mut usize,
    ) -> i32;
    pub fn dh_seal_open_offer(
        rx: *const c_void,
        aead: *const DhSealAead,
        body: *const u8,
        len: usize,
        plain: *mut u8,
        plain_cap: usize,
        out: *mut DhClipOffer,
    ) -> i32;
    pub fn dh_seal_open_chunk(
        rx: *const c_void,
        aead: *const DhSealAead,
        body: *const u8,
        len: usize,
        plain: *mut u8,
        plain_cap: usize,
        out: *mut DhClipChunk,
    ) -> i32;
    pub fn dh_clip_encode_id(id: u32, out: *mut u8, cap: usize) -> i32;
    pub fn dh_clip_encode_retransmit(id: u32, seq: u32, out: *mut u8, cap: usize) -> i32;
    pub fn dh_clip_encode_credit(id: u32, credits: u16, out: *mut u8, cap: usize) -> i32;
    pub fn dh_clip_decode_id(payload: *const u8, len: usize, id: *mut u32) -> bool;
    pub fn dh_clip_decode_retransmit(
        payload: *const u8,
        len: usize,
        id: *mut u32,
        seq: *mut u32,
    ) -> bool;
    pub fn dh_clip_decode_credit(
        payload: *const u8,
        len: usize,
        id: *mut u32,
        credits: *mut u16,
    ) -> bool;
    pub fn dh_clip_decode_offer_head(
        payload: *const u8,
        len: usize,
        out: *mut DhClipOfferHead,
    ) -> bool;
    pub fn dh_file_list_encode(
        entries: *const DhFileEntry,
        count: u16,
        out: *mut c_char,
        cap: usize,
    ) -> i32;
    pub fn dh_file_list_decode(json: *const c_char, len: usize, out: *mut DhFileList) -> bool;
    pub fn dh_xfer_init(xfer: *mut c_void, rx_buf: *mut u8, rx_cap: usize);
    pub fn dh_xfer_set_rx_buffer(xfer: *mut c_void, rx_buf: *mut u8, rx_cap: usize) -> bool;
    pub fn dh_xfer_offer(
        xfer: *mut c_void,
        kind: u8,
        meta: *const u8,
        meta_len: u16,
        data: *const u8,
        total: u64,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_provide(
        xfer: *mut c_void,
        data: *const u8,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_provide_fail(
        xfer: *mut c_void,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_pump(xfer: *mut c_void, actions: *mut DhXferAction, actions_cap: usize)
    -> usize;
    pub fn dh_xfer_retry_offer(
        xfer: *mut c_void,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_retry_done(
        xfer: *mut c_void,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_expire_tx(xfer: *mut c_void);
    pub fn dh_xfer_cancel_tx(
        xfer: *mut c_void,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_cancel_rx(
        xfer: *mut c_void,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_link_down(
        xfer: *mut c_void,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_rx_seal_replaced(
        xfer: *mut c_void,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_handle_offer(
        xfer: *mut c_void,
        offer: *const DhClipOffer,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_handle_offer_lazy(
        xfer: *mut c_void,
        offer: *const DhClipOffer,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_request_lazy(
        xfer: *mut c_void,
        id: u32,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_handle_request(
        xfer: *mut c_void,
        id: u32,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_handle_chunk(
        xfer: *mut c_void,
        chunk: *const DhClipChunk,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_handle_done(
        xfer: *mut c_void,
        id: u32,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_handle_received(
        xfer: *mut c_void,
        id: u32,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_handle_cancel(
        xfer: *mut c_void,
        id: u32,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_handle_retransmit(
        xfer: *mut c_void,
        id: u32,
        seq: u32,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_handle_credit(
        xfer: *mut c_void,
        id: u32,
        credits: u16,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_sweep_rx(
        xfer: *mut c_void,
        actions: *mut DhXferAction,
        actions_cap: usize,
    ) -> usize;
    pub fn dh_xfer_offer_info(xfer: *const c_void, out: *mut DhClipOffer) -> bool;
    pub fn dh_xfer_chunk_at(xfer: *const c_void, seq: u32, out: *mut DhClipChunk) -> bool;
    pub fn dh_helper_init(
        helper: *mut c_void,
        identity: *const DhHelperIdentity,
        board_public_key: *const u8,
    );
    pub fn dh_helper_set_payload_sink(
        helper: *mut c_void,
        callback: PayloadFn,
        context: *mut c_void,
    );
    pub fn dh_helper_device_appeared(
        helper: *mut c_void,
        which: u32,
        now_ms: u32,
        outputs: *mut c_void,
    );
    pub fn dh_helper_device_disappeared(helper: *mut c_void, now_ms: u32, outputs: *mut c_void);
    pub fn dh_helper_channels_acquired(
        helper: *mut c_void,
        count: u8,
        now_ms: u32,
        outputs: *mut c_void,
    );
    pub fn dh_helper_acquisition_refused(
        helper: *mut c_void,
        acquired: u8,
        of: u8,
        now_ms: u32,
        outputs: *mut c_void,
    );
    pub fn dh_helper_received_channel(
        helper: *mut c_void,
        channel: u8,
        data: *const u8,
        len: usize,
        now_ms: u32,
        outputs: *mut c_void,
    );
    pub fn dh_helper_transport_failed(helper: *mut c_void, now_ms: u32, outputs: *mut c_void);
    pub fn dh_helper_host_sleep(helper: *mut c_void, asleep: bool, now_ms: u32);
    pub fn dh_helper_tick(helper: *mut c_void, now_ms: u32, outputs: *mut c_void);
    pub fn dh_helper_emit(
        helper: *mut c_void,
        kind: u8,
        flags: u8,
        body: *const u8,
        body_len: usize,
        out: *mut u8,
        capacity: usize,
        out_len: *mut usize,
    ) -> i32;
    pub fn dh_helper_note_sent(helper: *mut c_void, now_ms: u32);
    pub fn dh_helper_note_send_refused(helper: *mut c_void);
}

pub fn helper_version_major() -> u16 {
    unsafe { dh_rs_helper_version_major() }
}

pub fn helper_version_minor() -> u16 {
    unsafe { dh_rs_helper_version_minor() }
}

pub const DH_OS_WINDOWS: u8 = 2;
pub const DH_BUILD_RELEASE: u8 = 0;

/// Values read directly from the compiled C headers.
///
/// The shared core is the source of truth. Rust-side constants are only safe
/// when this contract agrees with them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CoreContract {
    pub helper_size: usize,
    pub identity_size: usize,
    pub output_size: usize,
    pub outputs_size: usize,
    pub pair_size: usize,
    pub session_size: usize,
    pub seal_tx_size: usize,
    pub seal_rx_size: usize,
    pub xfer_size: usize,
    pub identity_public_key_offset: usize,
    pub identity_os_offset: usize,
    pub identity_ecdh_offset: usize,
    pub output_bytes_offset: usize,
    pub output_len_offset: usize,
    pub os_windows: u8,
    pub build_release: u8,
    pub protocol_version: u16,
    pub session_channel_count: u8,
    pub helper_frame_max: u8,
    pub helper_outputs_max: u8,
    pub helper_state_count: u8,
    pub clip_may_send: u8,
    pub clip_may_receive: u8,
    pub clip_cap_default_mb: u8,
    pub clip_cap_max_mb: u8,
    pub seal_exchange_len: u8,
    pub frame_max_payload: u16,
    pub auth_prefix_len: u8,
    pub file_list_encode_max: u16,
}

impl CoreContract {
    pub fn read() -> Self {
        unsafe {
            Self {
                helper_size: dh_rs_sizeof_helper(),
                identity_size: dh_rs_sizeof_helper_identity(),
                output_size: dh_rs_sizeof_helper_output(),
                outputs_size: dh_rs_sizeof_helper_outputs(),
                pair_size: dh_rs_sizeof_pair(),
                session_size: dh_rs_sizeof_session(),
                seal_tx_size: dh_rs_sizeof_seal_tx(),
                seal_rx_size: dh_rs_sizeof_seal_rx(),
                xfer_size: dh_rs_sizeof_xfer(),
                identity_public_key_offset: dh_rs_offsetof_identity_public_key(),
                identity_os_offset: dh_rs_offsetof_identity_os(),
                identity_ecdh_offset: dh_rs_offsetof_identity_ecdh(),
                output_bytes_offset: dh_rs_offsetof_output_bytes(),
                output_len_offset: dh_rs_offsetof_output_len(),
                os_windows: dh_rs_os_windows(),
                build_release: dh_rs_build_release(),
                protocol_version: dh_rs_protocol_version(),
                session_channel_count: dh_rs_session_channel_count(),
                helper_frame_max: dh_rs_helper_frame_max(),
                helper_outputs_max: dh_rs_helper_outputs_max(),
                helper_state_count: dh_rs_helper_state_count(),
                clip_may_send: dh_rs_clip_may_send(),
                clip_may_receive: dh_rs_clip_may_receive(),
                clip_cap_default_mb: dh_rs_clip_cap_default_mb(),
                clip_cap_max_mb: dh_rs_clip_cap_max_mb(),
                seal_exchange_len: dh_rs_seal_exchange_len(),
                frame_max_payload: dh_rs_frame_max_payload(),
                auth_prefix_len: dh_rs_auth_prefix_len(),
                file_list_encode_max: dh_rs_file_list_encode_max(),
            }
        }
    }
}
