// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Deterministic seams for a simulated Windows computer and board channel.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::core;
use crate::core::{
    DH_BUILD_RELEASE, DH_FRAME_MAX_PAYLOAD, DH_FRAME_MAX_SIZE, DH_HELPER_FRAME_MAX,
    DH_REPORT_FRAME_CONTINUES, DH_REPORT_FRAME_START, DH_REPORT_SIZE, DH_REPORT_STREAM_SIZE,
    DhFrameView, DhPair, DhSession,
};
use crate::session::{HelperSession, Identity, SessionOutput};

const DEFAULT_HELPER_KEY_ID: [u8; 8] = [0x22; 8];
const PAIRING_HELPER_PRIVATE: [u8; 32] = [0x11; 32];
const PAIRING_BOARD_PRIVATE: [u8; 32] = [0x22; 32];

pub struct FakeWindows {
    now_ms: u32,
    entropy: Arc<AtomicU8>,
}

impl Default for FakeWindows {
    fn default() -> Self {
        Self {
            now_ms: 0,
            entropy: Arc::new(AtomicU8::new(1)),
        }
    }
}

impl FakeWindows {
    pub fn session(&mut self) -> HelperSession {
        self.session_with_board_key(None)
    }

    pub fn paired_session(&mut self) -> HelperSession {
        self.session_with_board_key(Some([0x44; 64]))
    }

    pub fn key_id(&self) -> [u8; 8] {
        DEFAULT_HELPER_KEY_ID
    }

    fn session_with_board_key(&mut self, board_public_key: Option<[u8; 64]>) -> HelperSession {
        let entropy = Arc::clone(&self.entropy);
        HelperSession::new(
            Identity::from_callback([0x11; 64], DEFAULT_HELPER_KEY_ID, |_, shared| {
                *shared = [0x33; 32];
                true
            }),
            board_public_key,
            move |out| {
                for byte in out {
                    *byte = entropy.fetch_add(1, Ordering::Relaxed);
                }
            },
        )
    }

    pub fn now_ms(&self) -> u32 {
        self.now_ms
    }

    pub fn board_appears(session: &mut HelperSession) -> Vec<SessionOutput> {
        session.device_appeared(false, 0)
    }
}

/// A board-side peer driven by the production shared C session machine.
pub struct FakeBoard {
    pair: Box<DhPair>,
    session: Box<DhSession>,
    nonce: u8,
    identity_public: Option<[u8; 64]>,
}

impl FakeBoard {
    pub fn registered(windows: &FakeWindows, shared_secret: [u8; 32]) -> Self {
        Self::registered_with_key_id(windows.key_id(), shared_secret)
    }

    pub fn registered_with_key_id(key_id: [u8; 8], shared_secret: [u8; 32]) -> Self {
        Self::with_registration(key_id, shared_secret, None)
    }

    pub fn unpaired_with_identity(private_key: [u8; 32]) -> Self {
        let mut public_key = [0u8; 64];
        assert!(unsafe {
            core::dh_p256_public_from_private(private_key.as_ptr(), public_key.as_mut_ptr())
        });
        let mut pair = Box::new(DhPair::default());
        let mut session = Box::new(DhSession::default());

        unsafe {
            core::dh_pair_init(pair_ptr(&mut pair));
            assert!(core::dh_pair_set_identity(
                pair_ptr(&mut pair),
                private_key.as_ptr()
            ));
            core::dh_session_init(session_ptr(&mut session), DH_BUILD_RELEASE);
        }

        let mut board = Self {
            pair,
            session,
            nonce: 0x55,
            identity_public: Some(public_key),
        };
        board.stage_nonce();
        board
    }

    fn with_registration(
        key_id: [u8; 8],
        shared_secret: [u8; 32],
        identity_public: Option<[u8; 64]>,
    ) -> Self {
        let mut pair = Box::new(DhPair::default());
        let mut session = Box::new(DhSession::default());

        unsafe {
            core::dh_pair_init(pair_ptr(&mut pair));
            core::dh_pair_set_registration(
                pair_ptr(&mut pair),
                key_id.as_ptr(),
                shared_secret.as_ptr(),
            );
            core::dh_session_init(session_ptr(&mut session), DH_BUILD_RELEASE);
        }

        let mut board = Self {
            pair,
            session,
            nonce: 0x55,
            identity_public,
        };
        board.stage_nonce();
        board
    }

    pub fn open_pairing_window(&mut self, now_ms: u32) {
        unsafe {
            core::dh_pair_open_window(pair_ptr(&mut self.pair), now_ms);
        }
    }

    pub fn public_key(&self) -> Option<[u8; 64]> {
        self.identity_public
    }

    pub fn is_registered(&self) -> bool {
        unsafe { core::dh_rs_pair_registered((&*self.pair) as *const DhPair as *const c_void) }
    }

    pub fn receive_frame(&mut self, frame: &[u8], now_ms: u32) -> Vec<[u8; DH_REPORT_SIZE]> {
        if unsafe { core::dh_rs_session_needs_nonce(session_const_ptr(&self.session)) } {
            self.stage_nonce();
        }

        let mut view = DhFrameView {
            hdr: Default::default(),
            payload: std::ptr::null(),
        };
        let mut consumed = 0;
        let rc =
            unsafe { core::dh_frame_decode(frame.as_ptr(), frame.len(), &mut view, &mut consumed) };
        assert_eq!(rc, 0, "simulator requires one complete helper frame");
        assert_eq!(consumed, frame.len(), "simulator frame had trailing bytes");

        let mut reply = [0u8; DH_HELPER_FRAME_MAX];
        let mut reply_len = 0;
        let rc = unsafe {
            core::dh_session_on_frame(
                session_ptr(&mut self.session),
                pair_ptr(&mut self.pair),
                &view,
                now_ms,
                reply.as_mut_ptr(),
                reply.len(),
                &mut reply_len,
            )
        };
        assert_eq!(rc, 0, "board rejected a structurally valid helper frame");
        reports_from_frame(&reply[..reply_len])
    }

    /// Emit an authenticated board-to-helper frame after the session is live.
    pub fn emit_frame(&mut self, kind: u8, body: &[u8], now_ms: u32) -> Vec<[u8; DH_REPORT_SIZE]> {
        assert!(
            body.len() <= DH_FRAME_MAX_PAYLOAD,
            "simulated board body is larger than one frame"
        );
        let mut raw = [0u8; DH_FRAME_MAX_SIZE];
        let mut raw_len = 0;
        let rc = unsafe {
            core::dh_frame_encode(
                kind,
                0,
                body.as_ptr(),
                body.len(),
                raw.as_mut_ptr(),
                raw.len(),
                &mut raw_len,
            )
        };
        assert_eq!(rc, 0, "simulator could not encode board frame {kind:#x}");

        let mut view = DhFrameView {
            hdr: Default::default(),
            payload: std::ptr::null(),
        };
        let mut consumed = 0;
        let rc = unsafe { core::dh_frame_decode(raw.as_ptr(), raw_len, &mut view, &mut consumed) };
        assert_eq!(rc, 0, "simulator board frame did not decode");
        assert_eq!(consumed, raw_len);

        let mut out = [0u8; DH_FRAME_MAX_SIZE];
        let mut out_len = 0;
        let rc = unsafe {
            core::dh_session_emit_relayed(
                session_ptr(&mut self.session),
                &view,
                out.as_mut_ptr(),
                out.len(),
                &mut out_len,
            )
        };
        assert_eq!(rc, 0, "simulator board session could not emit {kind:#x}");
        unsafe {
            core::dh_session_note_sent(session_ptr(&mut self.session), now_ms);
        }
        reports_from_frame(&out[..out_len])
    }

    pub fn is_present(&self) -> bool {
        unsafe { core::dh_rs_session_present(session_const_ptr(&self.session)) }
    }

    fn stage_nonce(&mut self) {
        let nonce = [self.nonce; 16];
        self.nonce = self.nonce.wrapping_add(1);
        unsafe {
            core::dh_session_stage_nonce(session_ptr(&mut self.session), nonce.as_ptr());
        }
    }
}

/// A helper and board connected by an in-process HID report transport.
pub struct SimulatedPair {
    helper: HelperSession,
    board: FakeBoard,
    board_is_plugged: bool,
}

impl SimulatedPair {
    pub fn new() -> Self {
        let mut windows = FakeWindows::default();
        let helper = windows.paired_session();
        let board = FakeBoard::registered(&windows, [0x33; 32]);
        Self {
            helper,
            board,
            board_is_plugged: false,
        }
    }

    pub fn unpaired() -> Self {
        Self::from_private_keys(PAIRING_HELPER_PRIVATE, PAIRING_BOARD_PRIVATE, None)
    }

    fn from_private_keys(
        helper_private: [u8; 32],
        board_private: [u8; 32],
        board_public_key: Option<[u8; 64]>,
    ) -> Self {
        let windows = FakeWindows::default();
        let entropy = Arc::clone(&windows.entropy);
        let helper = HelperSession::new(
            identity_from_private(helper_private),
            board_public_key,
            move |out| {
                for byte in out {
                    *byte = entropy.fetch_add(1, Ordering::Relaxed);
                }
            },
        );
        Self {
            helper,
            board: FakeBoard::unpaired_with_identity(board_private),
            board_is_plugged: false,
        }
    }

    pub fn from_identity(
        identity: Identity,
        board_public_key: [u8; 64],
        board_key_id: [u8; 8],
        shared_secret: [u8; 32],
    ) -> Self {
        let windows = FakeWindows::default();
        let entropy = Arc::clone(&windows.entropy);
        let helper = HelperSession::new(identity, Some(board_public_key), move |out| {
            for byte in out {
                *byte = entropy.fetch_add(1, Ordering::Relaxed);
            }
        });
        Self {
            helper,
            board: FakeBoard::registered_with_key_id(board_key_id, shared_secret),
            board_is_plugged: false,
        }
    }

    pub fn session(&self) -> &HelperSession {
        &self.helper
    }

    pub fn session_mut(&mut self) -> &mut HelperSession {
        &mut self.helper
    }

    pub fn board_public_key(&self) -> [u8; 64] {
        self.board
            .public_key()
            .expect("an identity-bearing simulated board must publish a public key")
    }

    pub fn open_pairing_window(&mut self, now_ms: u32) {
        self.board.open_pairing_window(now_ms);
    }

    pub fn acquire(&mut self, now_ms: u32) -> Vec<SessionOutput> {
        let mut outputs = Vec::new();
        if !self.board_is_plugged {
            outputs.extend(self.helper.device_appeared(false, now_ms));
            self.board_is_plugged = true;
        }
        outputs.extend(self.helper.channels_acquired(2, now_ms));
        self.deliver(outputs, now_ms)
    }

    pub fn tick(&mut self, now_ms: u32) -> Vec<SessionOutput> {
        let outputs = self.helper.tick(now_ms);
        self.deliver(outputs, now_ms)
    }

    pub fn board_mut(&mut self) -> &mut FakeBoard {
        &mut self.board
    }

    pub fn receive_reports(
        &mut self,
        reports: &[[u8; DH_REPORT_SIZE]],
        now_ms: u32,
    ) -> Vec<SessionOutput> {
        let mut outputs = Vec::new();
        for report in reports {
            outputs.extend(self.helper.received(0, report, now_ms));
        }
        outputs
    }

    pub fn emit_board_frame(&mut self, kind: u8, body: &[u8], now_ms: u32) -> Vec<SessionOutput> {
        let reports = self.board.emit_frame(kind, body, now_ms);
        self.receive_reports(&reports, now_ms)
    }

    pub fn reconnect(&mut self, now_ms: u32) -> Vec<SessionOutput> {
        let mut outputs = self.helper.device_disappeared(now_ms);
        self.board_is_plugged = false;
        outputs.extend(self.acquire(now_ms));
        outputs
    }

    pub fn restart_helper(&mut self, board_public_key: [u8; 64]) {
        let windows = FakeWindows::default();
        let entropy = Arc::clone(&windows.entropy);
        self.helper = HelperSession::new(
            identity_from_private(PAIRING_HELPER_PRIVATE),
            Some(board_public_key),
            move |out| {
                for byte in out {
                    *byte = entropy.fetch_add(1, Ordering::Relaxed);
                }
            },
        );
        self.board_is_plugged = false;
    }

    pub fn replace_board_identity(
        &mut self,
        board_private: [u8; 32],
        now_ms: u32,
    ) -> Vec<SessionOutput> {
        let outputs = self.helper.device_disappeared(now_ms);
        self.board = FakeBoard::unpaired_with_identity(board_private);
        self.board_is_plugged = false;
        outputs
    }

    fn deliver(&mut self, outputs: Vec<SessionOutput>, now_ms: u32) -> Vec<SessionOutput> {
        let mut pending: VecDeque<SessionOutput> = outputs.into();
        let mut delivered = Vec::new();

        while let Some(output) = pending.pop_front() {
            if let SessionOutput::Send(frame) = &output {
                let reports = self.board.receive_frame(frame, now_ms);
                self.helper.note_sent(now_ms);
                for report in reports {
                    pending.extend(self.helper.received(0, &report, now_ms));
                }
            }
            delivered.push(output);
        }

        delivered
    }
}

impl Default for SimulatedPair {
    fn default() -> Self {
        Self::new()
    }
}

fn pair_ptr(pair: &mut Box<DhPair>) -> *mut c_void {
    (&mut **pair) as *mut DhPair as *mut c_void
}

fn identity_from_private(private_key: [u8; 32]) -> Identity {
    let mut public_key = [0u8; 64];
    let mut key_id = [0u8; 8];
    assert!(unsafe {
        core::dh_p256_public_from_private(private_key.as_ptr(), public_key.as_mut_ptr())
    });
    unsafe {
        core::dh_p256_key_id(public_key.as_ptr(), key_id.as_mut_ptr());
    }
    Identity::from_private_key(public_key, key_id, private_key)
}

fn session_ptr(session: &mut Box<DhSession>) -> *mut c_void {
    (&mut **session) as *mut DhSession as *mut c_void
}

fn session_const_ptr(session: &DhSession) -> *const c_void {
    session as *const DhSession as *const c_void
}

fn reports_from_frame(frame: &[u8]) -> Vec<[u8; DH_REPORT_SIZE]> {
    if frame.is_empty() {
        return Vec::new();
    }

    frame
        .chunks(DH_REPORT_STREAM_SIZE)
        .enumerate()
        .map(|(index, chunk)| {
            let mut report = [0u8; DH_REPORT_SIZE];
            report[0] = if index == 0 {
                DH_REPORT_FRAME_START
            } else {
                DH_REPORT_FRAME_CONTINUES
            };
            report[1..1 + chunk.len()].copy_from_slice(chunk);
            report
        })
        .collect()
}
