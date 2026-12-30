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

pub type DeviceDrops = DhDeviceDrops;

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

    #[cfg(test)]
    pub(crate) fn ecdh(&mut self, peer: &[u8; 64], shared: &mut [u8; 32]) -> bool {
        (self.ecdh)(peer, shared)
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
        present.then_some(drops)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> Identity {
        Identity::from_callback([0x31; 64], [0x42; 8], |_, shared| {
            shared.fill(0x53);
            true
        })
    }

    #[test]
    fn identity_ecdh_output_is_available_to_the_shared_core() {
        let mut state = IdentityCallbackState {
            identity: identity(),
            entropy: Box::new(|bytes| bytes.fill(0x54)),
            payload: None,
        };
        let peer = [0x23; 64];
        let mut shared = [0; 32];
        let mut entropy = [0; 4];

        assert!(unsafe {
            ecdh_callback(
                (&mut state as *mut IdentityCallbackState).cast(),
                peer.as_ptr(),
                shared.as_mut_ptr(),
            )
        });
        assert_eq!(shared, [0x53; 32]);
        unsafe {
            entropy_callback(
                (&mut state as *mut IdentityCallbackState).cast(),
                entropy.as_mut_ptr(),
                entropy.len(),
            );
        }
        assert_eq!(entropy, [0x54; 4]);
    }

    #[test]
    fn the_test_only_ecdh_accessor_uses_the_identity_callback() {
        let mut identity = identity();
        let mut shared = [0; 32];

        assert!(identity.ecdh(&[0x23; 64], &mut shared));
        assert_eq!(shared, [0x53; 32]);
    }

    #[test]
    fn callback_debug_names_only_the_public_identity_fields() {
        let mut state = IdentityCallbackState {
            identity: identity(),
            entropy: Box::new(|bytes| bytes.fill(0x55)),
            payload: None,
        };
        let mut entropy = [0; 1];
        unsafe {
            entropy_callback(
                (&mut state as *mut IdentityCallbackState).cast(),
                entropy.as_mut_ptr(),
                entropy.len(),
            );
        }
        assert_eq!(entropy, [0x55]);

        let debug = format!("{state:?}");
        assert!(debug.contains("IdentityCallbackState"));
        assert!(debug.contains("public_key"));
        assert!(debug.contains("key_id"));
        assert!(debug.contains(".."));
        assert!(!debug.contains("entropy"));
        assert!(!debug.contains("payload"));
    }

    #[test]
    fn collected_outputs_carry_policy_unknown_and_overflow_facts() {
        let mut session = HelperSession::new(identity(), None, |bytes| bytes.fill(0x56));
        let mut entropy = [0; 3];
        unsafe {
            entropy_callback(
                (&mut *session._callbacks as *mut IdentityCallbackState).cast(),
                entropy.as_mut_ptr(),
                entropy.len(),
            );
        }
        assert_eq!(entropy, [0x56; 3]);
        let view = unsafe { &mut *(session.outputs_ptr() as *mut DhHelperOutputsView) };
        view.count = 2;
        view.overflow = 3;
        view.items[0].kind = DH_HELPER_OUT_CLIP_POLICY;
        view.items[0].a = 5;
        view.items[0].b = 32;
        view.items[0].len = 0;
        view.items[1].kind = 250;
        view.items[1].len = 0;

        assert_eq!(
            session.collect_outputs(),
            [
                SessionOutput::ClipPolicy {
                    flags: 5,
                    cap_mb: 32,
                },
                SessionOutput::Unknown(
                    "the core produced output kind 250, which Rust does not carry".to_owned()
                ),
                SessionOutput::Note {
                    code: 0,
                    a: 3,
                    b: 0,
                },
            ]
        );
    }

    #[test]
    fn payload_callback_is_safe_with_and_without_a_sink() {
        let mut state = IdentityCallbackState {
            identity: identity(),
            entropy: Box::new(|bytes| bytes.fill(0x57)),
            payload: None,
        };
        let mut entropy = [0; 1];
        unsafe {
            entropy_callback(
                (&mut state as *mut IdentityCallbackState).cast(),
                entropy.as_mut_ptr(),
                entropy.len(),
            );
        }
        assert_eq!(entropy, [0x57]);
        unsafe {
            payload_callback(
                (&mut state as *mut IdentityCallbackState).cast(),
                7,
                [1].as_ptr(),
                1,
            );
        }

        let received = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = std::rc::Rc::clone(&received);
        state.payload = Some(Box::new(move |kind, body| {
            sink.borrow_mut().push((kind, body.to_vec()));
        }));
        unsafe {
            payload_callback(
                (&mut state as *mut IdentityCallbackState).cast(),
                8,
                [2, 3].as_ptr(),
                2,
            );
        }
        assert_eq!(*received.borrow(), [(8, vec![2, 3])]);
    }
}
