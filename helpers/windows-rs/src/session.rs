// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::ffi::c_void;
use std::fmt;
use std::ptr;

use crate::core;
use crate::core::{
    DH_BUILD_RELEASE, DH_HELPER_OUT_CLIP_POLICY, DH_HELPER_OUT_CLOSE_CHANNELS, DH_HELPER_OUT_NOTE,
    DH_HELPER_OUT_OPEN_CHANNELS, DH_HELPER_OUT_RETRY, DH_HELPER_OUT_SEND, DH_HELPER_OUT_STATE,
    DH_HELPER_OUT_STORE_BOARD_KEY, DH_HELPER_OUTPUTS_MAX, DH_OS_WINDOWS, DhDeviceDrops, DhHelper,
    DhHelperIdentity, DhHelperOutputs, DhHelperOutputsView,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionState {
    Quiet,
    Connected,
    ReconnectingRepeatedly,
    NotPaired,
    DeviceInConfigMode,
    DeviceAbsent,
    VersionIncompatible,
    ListenerDetected,
    BoardIdentityChanged,
    ConnectedConfigMode,
    Unknown(u8),
}

impl From<u8> for SessionState {
    fn from(value: u8) -> Self {
        match value {
            0 => Self::Quiet,
            1 => Self::Connected,
            2 => Self::ReconnectingRepeatedly,
            3 => Self::NotPaired,
            4 => Self::DeviceInConfigMode,
            5 => Self::DeviceAbsent,
            6 => Self::VersionIncompatible,
            7 => Self::ListenerDetected,
            8 => Self::BoardIdentityChanged,
            9 => Self::ConnectedConfigMode,
            other => Self::Unknown(other),
        }
    }
}

impl SessionState {
    pub fn code(self) -> u8 {
        match self {
            Self::Quiet => 0,
            Self::Connected => 1,
            Self::ReconnectingRepeatedly => 2,
            Self::NotPaired => 3,
            Self::DeviceInConfigMode => 4,
            Self::DeviceAbsent => 5,
            Self::VersionIncompatible => 6,
            Self::ListenerDetected => 7,
            Self::BoardIdentityChanged => 8,
            Self::ConnectedConfigMode => 9,
            Self::Unknown(value) => value,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Negotiated {
    pub channel_count: u8,
    pub max_chunk: u16,
    pub device_build: u8,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DeviceDrops {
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionOutput {
    StoreBoardKey(Vec<u8>),
    OpenChannels,
    CloseChannels,
    Send(Vec<u8>),
    State(u8),
    Retry(u32),
    Note { code: u8, a: i32, b: i32 },
    ClipPolicy { flags: u8, cap_mb: u8 },
    Unknown(String),
}

type EcdhCallback = Box<dyn FnMut(&[u8; 64], &mut [u8; 32]) -> bool>;
type EntropyCallback = Box<dyn FnMut(&mut [u8])>;
type PayloadCallback = Box<dyn FnMut(u8, &[u8])>;

pub struct Identity {
    pub public_key: [u8; 64],
    pub key_id: [u8; 8],
    ecdh: EcdhCallback,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("public_key", &self.public_key)
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

impl Identity {
    pub fn from_callback<F>(public_key: [u8; 64], key_id: [u8; 8], ecdh: F) -> Self
    where
        F: FnMut(&[u8; 64], &mut [u8; 32]) -> bool + 'static,
    {
        Self {
            public_key,
            key_id,
            ecdh: Box::new(ecdh),
        }
    }

    pub fn from_private_key(public_key: [u8; 64], key_id: [u8; 8], private_key: [u8; 32]) -> Self {
        let private_key = PrivateKey(private_key);
        Self::from_callback(public_key, key_id, move |peer, shared| unsafe {
            core::dh_p256_ecdh(private_key.0.as_ptr(), peer.as_ptr(), shared.as_mut_ptr())
        })
    }
}

struct PrivateKey([u8; 32]);

impl Drop for PrivateKey {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            unsafe {
                ptr::write_volatile(byte, 0);
            }
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

impl fmt::Debug for IdentityCallbackState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdentityCallbackState")
            .field("public_key", &self.identity.public_key)
            .field("key_id", &self.identity.key_id)
            .finish_non_exhaustive()
    }
}

struct IdentityCallbackState {
    identity: Identity,
    entropy: EntropyCallback,
    payload: Option<PayloadCallback>,
}

pub struct HelperSession {
    _callbacks: Box<IdentityCallbackState>,
    _identity: Box<DhHelperIdentity>,
    helper: Box<DhHelper>,
    outputs: Box<DhHelperOutputs>,
}

impl HelperSession {
    pub fn new<E>(identity: Identity, board_public_key: Option<[u8; 64]>, entropy: E) -> Self
    where
        E: FnMut(&mut [u8]) + 'static,
    {
        let mut callbacks = Box::new(IdentityCallbackState {
            identity,
            entropy: Box::new(entropy),
            payload: None,
        });

        let callback_ctx = (&mut *callbacks) as *mut IdentityCallbackState as *mut c_void;
        let mut identity = Box::new(DhHelperIdentity {
            ctx: callback_ctx,
            public_key: callbacks.identity.public_key,
            key_id: callbacks.identity.key_id,
            os: DH_OS_WINDOWS,
            build_type: DH_BUILD_RELEASE,
            ecdh: Some(ecdh_callback),
            entropy: Some(entropy_callback),
        });
        let mut helper = Box::new(DhHelper::default());
        let outputs = Box::new(DhHelperOutputs::default());

        unsafe {
            core::dh_helper_init(
                (&mut *helper) as *mut DhHelper as *mut c_void,
                (&mut *identity) as *mut DhHelperIdentity,
                board_public_key
                    .as_ref()
                    .map_or(std::ptr::null(), |key| key.as_ptr()),
            );
            core::dh_helper_set_payload_sink(
                (&mut *helper) as *mut DhHelper as *mut c_void,
                Some(payload_callback),
                callback_ctx,
            );
        }

        Self {
            _callbacks: callbacks,
            _identity: identity,
            helper,
            outputs,
        }
    }

    pub fn set_payload_sink<F>(&mut self, sink: F)
    where
        F: FnMut(u8, &[u8]) + 'static,
    {
        self._callbacks.payload = Some(Box::new(sink));
    }

    pub fn device_appeared(&mut self, config_mode: bool, now_ms: u32) -> Vec<SessionOutput> {
        unsafe {
            core::dh_helper_outputs_reset(self.outputs_ptr());
            core::dh_helper_device_appeared(
                self.helper_ptr(),
                u32::from(config_mode),
                now_ms,
                self.outputs_ptr(),
            );
        }
        self.collect_outputs()
    }

    pub fn device_disappeared(&mut self, now_ms: u32) -> Vec<SessionOutput> {
        unsafe {
            core::dh_helper_outputs_reset(self.outputs_ptr());
            core::dh_helper_device_disappeared(self.helper_ptr(), now_ms, self.outputs_ptr());
        }
        self.collect_outputs()
    }

    pub fn channels_acquired(&mut self, count: u8, now_ms: u32) -> Vec<SessionOutput> {
        unsafe {
            core::dh_helper_outputs_reset(self.outputs_ptr());
            core::dh_helper_channels_acquired(self.helper_ptr(), count, now_ms, self.outputs_ptr());
        }
        self.collect_outputs()
    }

    pub fn acquisition_refused(&mut self, acquired: u8, of: u8, now_ms: u32) -> Vec<SessionOutput> {
        unsafe {
            core::dh_helper_outputs_reset(self.outputs_ptr());
            core::dh_helper_acquisition_refused(
                self.helper_ptr(),
                acquired,
                of,
                now_ms,
                self.outputs_ptr(),
            );
        }
        self.collect_outputs()
    }

    pub fn received(&mut self, channel: u8, data: &[u8], now_ms: u32) -> Vec<SessionOutput> {
        unsafe {
            core::dh_helper_outputs_reset(self.outputs_ptr());
            core::dh_helper_received_channel(
                self.helper_ptr(),
                channel,
                data.as_ptr(),
                data.len(),
                now_ms,
                self.outputs_ptr(),
            );
        }
        self.collect_outputs()
    }

    pub fn transport_failed(&mut self, now_ms: u32) -> Vec<SessionOutput> {
        unsafe {
            core::dh_helper_outputs_reset(self.outputs_ptr());
            core::dh_helper_transport_failed(self.helper_ptr(), now_ms, self.outputs_ptr());
        }
        self.collect_outputs()
    }

    pub fn host_sleep(&mut self, asleep: bool, now_ms: u32) {
        unsafe {
            core::dh_helper_host_sleep(self.helper_ptr(), asleep, now_ms);
        }
    }

    pub fn tick(&mut self, now_ms: u32) -> Vec<SessionOutput> {
        unsafe {
            core::dh_helper_outputs_reset(self.outputs_ptr());
            core::dh_helper_tick(self.helper_ptr(), now_ms, self.outputs_ptr());
        }
        self.collect_outputs()
    }

    pub fn emit(&mut self, kind: u8, body: &[u8]) -> Option<Vec<u8>> {
        let mut frame = vec![0; core::DH_FRAME_MAX_SIZE];
        let mut written = 0;
        let rc = unsafe {
            core::dh_helper_emit(
                self.helper_ptr(),
                kind,
                0,
                body.as_ptr(),
                body.len(),
                frame.as_mut_ptr(),
                frame.len(),
                &mut written,
            )
        };
        if rc != 0 || written > frame.len() {
            return None;
        }
        frame.truncate(written);
        Some(frame)
    }

    pub fn note_sent(&mut self, now_ms: u32) {
        unsafe {
            core::dh_helper_note_sent(self.helper_ptr(), now_ms);
        }
    }

    pub fn note_send_refused(&mut self) {
        unsafe {
            core::dh_helper_note_send_refused(self.helper_ptr());
        }
    }

    pub fn state(&self) -> SessionState {
        SessionState::from(unsafe { core::dh_rs_helper_state(self.helper_const_ptr()) })
    }

    pub fn have_negotiated(&self) -> bool {
        unsafe { core::dh_rs_helper_have_negotiated(self.helper_const_ptr()) }
    }

    pub fn negotiated(&self) -> Option<Negotiated> {
        self.have_negotiated().then(|| unsafe {
            Negotiated {
                channel_count: core::dh_rs_helper_negotiated_channel_count(self.helper_const_ptr()),
                max_chunk: core::dh_rs_helper_negotiated_max_chunk(self.helper_const_ptr()),
                device_build: core::dh_rs_helper_negotiated_device_build(self.helper_const_ptr()),
            }
        })
    }

    pub fn can_send_bulk(&self) -> bool {
        unsafe { core::dh_rs_helper_can_send_bulk(self.helper_const_ptr()) }
    }

    pub fn clip_flags(&self) -> u8 {
        unsafe { core::dh_rs_helper_clip_flags(self.helper_const_ptr()) }
    }

    pub fn clip_cap_mb(&self) -> u8 {
        unsafe { core::dh_rs_helper_clip_cap_mb(self.helper_const_ptr()) }
    }

    pub fn may_send_clip(&self) -> bool {
        unsafe { core::dh_rs_helper_may_send_clip(self.helper_const_ptr()) }
    }

    pub fn may_receive_clip(&self) -> bool {
        unsafe { core::dh_rs_helper_may_receive_clip(self.helper_const_ptr()) }
    }

    pub fn device_drops(&self) -> Option<DeviceDrops> {
        let mut drops = DhDeviceDrops::default();
        let present =
            unsafe { core::dh_rs_helper_device_drops(self.helper_const_ptr(), &mut drops) };
        present.then_some(DeviceDrops {
            reports: drops.reports,
            inbound: drops.inbound,
            outq: drops.outq,
            unsent: drops.unsent,
            orphans: drops.orphans,
            truncated: drops.truncated,
            relay_q: drops.relay_q,
            frames_in: drops.frames_in,
            reports_in: drops.reports_in,
            frames_refused: drops.frames_refused,
            outq_priority: drops.outq_priority,
            outq_bad_header: drops.outq_bad_header,
        })
    }

    fn helper_ptr(&mut self) -> *mut c_void {
        (&mut *self.helper) as *mut DhHelper as *mut c_void
    }

    fn helper_const_ptr(&self) -> *const c_void {
        (&*self.helper) as *const DhHelper as *const c_void
    }

    fn outputs_ptr(&mut self) -> *mut c_void {
        (&mut *self.outputs) as *mut DhHelperOutputs as *mut c_void
    }

    fn collect_outputs(&mut self) -> Vec<SessionOutput> {
        let view = unsafe { &*(self.outputs_ptr() as *const DhHelperOutputsView) };
        let count = view.count.min(DH_HELPER_OUTPUTS_MAX);
        let mut result = Vec::with_capacity(count + usize::from(view.overflow > 0));
        for item in &view.items[..count] {
            result.push(match item.kind {
                DH_HELPER_OUT_STORE_BOARD_KEY => {
                    SessionOutput::StoreBoardKey(item.bytes[..item.len].to_vec())
                }
                DH_HELPER_OUT_OPEN_CHANNELS => SessionOutput::OpenChannels,
                DH_HELPER_OUT_CLOSE_CHANNELS => SessionOutput::CloseChannels,
                DH_HELPER_OUT_SEND => SessionOutput::Send(item.bytes[..item.len].to_vec()),
                DH_HELPER_OUT_STATE => SessionOutput::State(item.state),
                DH_HELPER_OUT_RETRY => SessionOutput::Retry(item.a as u32),
                DH_HELPER_OUT_NOTE => SessionOutput::Note {
                    code: item.note,
                    a: item.a,
                    b: item.b,
                },
                DH_HELPER_OUT_CLIP_POLICY => SessionOutput::ClipPolicy {
                    flags: item.a as u8,
                    cap_mb: item.b as u8,
                },
                unknown => SessionOutput::Unknown(format!(
                    "the core produced output kind {unknown}, which Rust does not carry"
                )),
            });
        }
        if view.overflow > 0 {
            result.push(SessionOutput::Note {
                code: 0,
                a: view.overflow as i32,
                b: 0,
            });
        }
        result
    }
}

unsafe extern "C" fn ecdh_callback(
    ctx: *mut c_void,
    board_public: *const u8,
    shared: *mut u8,
) -> bool {
    let state = unsafe { &mut *(ctx as *mut IdentityCallbackState) };
    let peer: &[u8; 64] = unsafe { &*(board_public as *const [u8; 64]) };
    let shared: &mut [u8; 32] = unsafe { &mut *(shared as *mut [u8; 32]) };
    (state.identity.ecdh)(peer, shared)
}

unsafe extern "C" fn entropy_callback(ctx: *mut c_void, out: *mut u8, len: usize) {
    let state = unsafe { &mut *(ctx as *mut IdentityCallbackState) };
    let bytes = unsafe { std::slice::from_raw_parts_mut(out, len) };
    (state.entropy)(bytes);
}

unsafe extern "C" fn payload_callback(ctx: *mut c_void, kind: u8, body: *const u8, len: usize) {
    let state = unsafe { &mut *(ctx as *mut IdentityCallbackState) };
    let bytes = unsafe { std::slice::from_raw_parts(body, len) };
    if let Some(payload) = state.payload.as_mut() {
        payload(kind, bytes);
    }
}
