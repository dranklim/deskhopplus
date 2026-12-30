// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Clipboard and file-transfer joining over the shared C transfer core.

use std::ffi::{c_char, c_void};

use crate::core;
use crate::core::{
    DH_FRAME_AUTH_PREFIX_SIZE, DH_FRAME_MAX_PAYLOAD, DH_MSG_CLIP_CANCEL, DH_MSG_CLIP_CHUNK,
    DH_MSG_CLIP_CREDIT, DH_MSG_CLIP_DONE, DH_MSG_CLIP_OFFER, DH_MSG_CLIP_RECEIVED,
    DH_MSG_CLIP_REQUEST, DH_MSG_CLIP_RETRANSMIT, DH_MSG_SEAL_ACCEPT, DH_MSG_SEAL_OFFER,
    DH_MSG_SEAL_STALE, DH_SEAL_ERR_UNKNOWN_ID, DH_SEAL_EXCHANGE_LEN, DH_XFER_ACT_DELIVERED,
    DH_XFER_ACT_FAILED, DH_XFER_ACT_NEED_DATA, DH_XFER_ACT_PROTOCOL_ERROR, DH_XFER_ACT_SEND_CANCEL,
    DH_XFER_ACT_SEND_CHUNK, DH_XFER_ACT_SEND_CREDIT, DH_XFER_ACT_SEND_DONE,
    DH_XFER_ACT_SEND_DONE_RETRY, DH_XFER_ACT_SEND_OFFER, DH_XFER_ACT_SEND_OFFER_RETRY,
    DH_XFER_ACT_SEND_RECEIVED, DH_XFER_ACT_SEND_REQUEST, DH_XFER_ACT_SEND_RETRANSMIT,
    DH_XFER_BATCH_MAX, DhClipChunk, DhClipOffer, DhClipOfferHead, DhFileEntry, DhFileList,
    DhSealAead, DhSealEntropy, DhSealRx, DhSealTx, DhXfer, DhXferAction,
};

const DEFAULT_CAPACITY: usize = 10 * 1024 * 1024;
const MAX_BODY: usize = DH_FRAME_MAX_PAYLOAD - DH_FRAME_AUTH_PREFIX_SIZE;
const EAGER_IMAGE_THRESHOLD: u64 = 256 * 1024;
const FILE_PROMPT_THRESHOLD: u64 = 1024 * 1024;
const MEASURED_BYTES_PER_SECOND: u64 = 33 * 1024;
const HOLD_TIMEOUT_MS: u32 = 120_000;
const RECENT_ARRIVAL_MS: u32 = 5_000;
const STALL_TIMEOUT_MS: u32 = 30_000;
const RECEIPT_TIMEOUT_MS: u32 = 60_000;
const SWEEP_DELAY_MS: u32 = 2_000;

type EntropySource = Box<dyn FnMut(&mut [u8])>;
type FileProvider = Box<dyn FnMut(&mut Vec<u8>) -> bool>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ClipKind {
    Text = 0,
    Png = 1,
    Files = 2,
    Bundle = 3,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClipOutput {
    Send { kind: u8, body: Vec<u8> },
    Deliver { kind: ClipKind, bytes: Vec<u8> },
    LazyImage { transfer_id: u32, total: u64 },
    CancelLazyImage { transfer_id: u32 },
    DeliverFiles(FileDelivery),
    FileOffer(FileOffer),
    FileOfferWithdrawn { transfer_id: u32 },
    Note(String),
    TellUser(String),
    ProtocolError(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileEntry {
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileOffer {
    pub id: u32,
    pub total: u64,
    pub files: Vec<FileEntry>,
}

impl FileOffer {
    pub fn estimated_seconds(&self) -> u32 {
        self.total
            .div_ceil(MEASURED_BYTES_PER_SECOND)
            .try_into()
            .unwrap_or(u32::MAX)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileDelivery {
    pub files: Vec<FileEntry>,
    pub bytes: Vec<u8>,
}

pub trait AeadProvider {
    fn seal(
        &mut self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        aad: &[u8],
        plaintext: &[u8],
        ciphertext: &mut [u8],
        tag: &mut [u8; 16],
    ) -> bool;

    fn open(
        &mut self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        aad: &[u8],
        ciphertext: &[u8],
        tag: &[u8; 16],
        plaintext: &mut [u8],
    ) -> bool;
}

struct AeadCallbacks {
    provider: Option<Box<dyn AeadProvider>>,
}

struct HeldOffer {
    offer: FileOffer,
    announced: bool,
    since: Option<u32>,
}

pub struct ClipService {
    seal_tx: Box<DhSealTx>,
    seal_rx: Box<DhSealRx>,
    xfer: Box<DhXfer>,
    _aead_callbacks: Box<AeadCallbacks>,
    aead: Box<DhSealAead>,
    aead_available: bool,
    entropy: EntropySource,
    rx_buffer: Vec<u8>,
    tx_payload: Vec<u8>,
    may_send: bool,
    may_receive: bool,
    have_pending: bool,
    pending_kind: ClipKind,
    pending: Vec<u8>,
    pending_is_files: bool,
    pending_files: Vec<FileEntry>,
    pending_meta: Vec<u8>,
    pending_total: u64,
    pending_provider: Option<FileProvider>,
    outgoing_provider: Option<FileProvider>,
    tx_meta: Vec<u8>,
    held_offer: Option<HeldOffer>,
    too_big_waiting: Option<String>,
    saw_arrival: bool,
    have_arrived: bool,
    arrived_at: u32,
    cap_bytes: usize,
    cap_megabytes: u8,
    wanted_capacity: usize,
    lazy_image_id: Option<u32>,
    tx_progress: u32,
    offer_retry_timed: bool,
    offer_retry_mark: u32,
    offer_retry_since: u32,
    receipt_probe_since: u32,
    seal_waiting_timed: bool,
    seal_waiting_since: u32,
    seal_retry_since: u32,
    receiving_timed: bool,
    receiving_since: u32,
    receiving_mark: u32,
    swept_since: u32,
    reoffer_when_sealed: bool,
}

impl ClipService {
    pub const DEFAULT_CAPACITY: usize = DEFAULT_CAPACITY;
    pub const EAGER_IMAGE_THRESHOLD: u64 = EAGER_IMAGE_THRESHOLD;
    pub const FILE_PROMPT_THRESHOLD: u64 = FILE_PROMPT_THRESHOLD;
    pub const MEASURED_BYTES_PER_SECOND: u64 = MEASURED_BYTES_PER_SECOND;
    pub const HOLD_TIMEOUT_MS: u32 = HOLD_TIMEOUT_MS;
    pub const RECENT_ARRIVAL_MS: u32 = RECENT_ARRIVAL_MS;
    pub const STALL_TIMEOUT_MS: u32 = STALL_TIMEOUT_MS;
    pub const RECEIPT_TIMEOUT_MS: u32 = RECEIPT_TIMEOUT_MS;
    pub const SWEEP_DELAY_MS: u32 = SWEEP_DELAY_MS;

    pub fn new<E>(provider: Box<dyn AeadProvider>, entropy: E, capacity: usize) -> Self
    where
        E: FnMut(&mut [u8]) + 'static,
    {
        Self::with_callbacks(
            AeadCallbacks {
                provider: Some(provider),
            },
            true,
            Box::new(entropy),
            capacity,
        )
    }

    pub fn without_aead<E>(entropy: E, capacity: usize) -> Self
    where
        E: FnMut(&mut [u8]) + 'static,
    {
        Self::with_callbacks(
            AeadCallbacks { provider: None },
            false,
            Box::new(entropy),
            capacity,
        )
    }

    fn with_callbacks(
        callbacks: AeadCallbacks,
        aead_available: bool,
        entropy: EntropySource,
        capacity: usize,
    ) -> Self {
        let mut callbacks = Box::new(callbacks);
        let callback_context = (&mut *callbacks) as *mut AeadCallbacks as *mut c_void;
        let aead = Box::new(DhSealAead {
            ctx: callback_context,
            seal: Some(aead_seal),
            open: Some(aead_open),
        });
        let mut seal_tx = Box::new(DhSealTx::default());
        let mut seal_rx = Box::new(DhSealRx::default());
        let mut xfer = Box::new(DhXfer::default());
        let mut rx_buffer = vec![0u8; capacity];
        unsafe {
            core::dh_seal_tx_init((&mut *seal_tx) as *mut DhSealTx as *mut c_void);
            core::dh_seal_rx_init((&mut *seal_rx) as *mut DhSealRx as *mut c_void);
            core::dh_xfer_init(
                (&mut *xfer) as *mut DhXfer as *mut c_void,
                rx_buffer.as_mut_ptr(),
                rx_buffer.len(),
            );
        }

        Self {
            seal_tx,
            seal_rx,
            xfer,
            _aead_callbacks: callbacks,
            aead,
            aead_available,
            entropy,
            rx_buffer,
            tx_payload: Vec::new(),
            may_send: true,
            may_receive: true,
            have_pending: false,
            pending_kind: ClipKind::Text,
            pending: Vec::new(),
            pending_is_files: false,
            pending_files: Vec::new(),
            pending_meta: Vec::new(),
            pending_total: 0,
            pending_provider: None,
            outgoing_provider: None,
            tx_meta: Vec::new(),
            held_offer: None,
            too_big_waiting: None,
            saw_arrival: false,
            have_arrived: false,
            arrived_at: 0,
            cap_bytes: 0,
            cap_megabytes: 0,
            wanted_capacity: 0,
            lazy_image_id: None,
            tx_progress: 0,
            offer_retry_timed: false,
            offer_retry_mark: 0,
            offer_retry_since: 0,
            receipt_probe_since: 0,
            seal_waiting_timed: false,
            seal_waiting_since: 0,
            seal_retry_since: 0,
            receiving_timed: false,
            receiving_since: 0,
            receiving_mark: 0,
            swept_since: 0,
            reoffer_when_sealed: false,
        }
    }

    pub fn local_copy(&mut self, kind: ClipKind, bytes: &[u8]) -> Vec<ClipOutput> {
        if !self.may_send {
            return vec![ClipOutput::Note(
                "a copy was not offered: the board has clipboard sending turned off in this direction"
                    .to_owned(),
            )];
        }
        if bytes.is_empty() {
            return Vec::new();
        }
        if !self.aead_available {
            return vec![ClipOutput::Note(
                "a copy was not offered: this machine has no AES-GCM provider, and a payload never goes out unsealed"
                    .to_owned(),
            )];
        }

        self.have_pending = true;
        self.pending_is_files = false;
        self.pending_kind = kind;
        self.pending.clear();
        self.pending.extend_from_slice(bytes);
        self.pending_files.clear();
        self.pending_meta.clear();
        self.pending_total = 0;
        self.pending_provider = None;
        self.start_pending_if_sealed()
    }

    pub fn local_copy_files<F>(&mut self, files: Vec<FileEntry>, provider: F) -> Vec<ClipOutput>
    where
        F: FnMut(&mut Vec<u8>) -> bool + 'static,
    {
        if !self.may_send {
            return vec![ClipOutput::Note(
                "a file copy was not offered: the board has clipboard sending turned off in this direction"
                    .to_owned(),
            )];
        }
        if files.is_empty() {
            return Vec::new();
        }
        if !self.aead_available {
            return vec![ClipOutput::Note(
                "a file copy was not offered: this machine has no AES-GCM provider, and a payload never goes out unsealed"
                    .to_owned(),
            )];
        }

        let Some(meta) = encode_file_list(&files) else {
            return vec![ClipOutput::Note(format!(
                "{} file(s) were copied and their names would not fit one offer, so nothing was sent",
                files.len()
            ))];
        };
        let mut total = 0u64;
        for file in &files {
            let Some(next) = total.checked_add(file.size) else {
                return vec![ClipOutput::Note(
                    "the copied files add up to more than can be transferred".to_owned(),
                )];
            };
            total = next;
        }

        self.have_pending = true;
        self.pending_is_files = true;
        self.pending_kind = ClipKind::Files;
        self.pending.clear();
        self.pending_files = files;
        self.pending_meta = meta;
        self.pending_total = total;
        self.pending_provider = Some(Box::new(provider));
        self.start_pending_if_sealed()
    }

    pub fn user_is_here(&mut self) -> Vec<ClipOutput> {
        self.saw_arrival = true;
        let mut outputs = Vec::new();
        if let Some(message) = self.too_big_waiting.take() {
            outputs.push(ClipOutput::TellUser(message));
        }
        outputs.extend(self.announce_held());
        outputs
    }

    pub fn accept_files(&mut self, id: u32) -> Vec<ClipOutput> {
        let Some(held) = self.held_offer.as_ref() else {
            return Vec::new();
        };
        if held.offer.id != id {
            return Vec::new();
        }
        let offer = self
            .held_offer
            .take()
            .expect("held offer checked above")
            .offer;

        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_request_lazy(self.xfer_ptr(), id, actions.as_mut_ptr(), actions.len())
        };
        let mut outputs = self.render(&actions[..count]);
        outputs.push(ClipOutput::Note(format!(
            "{} file(s), {} bytes, were accepted here and asked for",
            offer.files.len(),
            offer.total
        )));
        outputs
    }

    pub fn decline_files(&mut self, id: u32) -> Vec<ClipOutput> {
        let Some(held) = self.held_offer.as_ref() else {
            return Vec::new();
        };
        if held.offer.id != id {
            return Vec::new();
        }
        let offer = self
            .held_offer
            .take()
            .expect("held offer checked above")
            .offer;

        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_cancel_rx(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
        };
        let mut outputs = self.render(&actions[..count]);
        outputs.push(ClipOutput::FileOfferWithdrawn { transfer_id: id });
        outputs.push(ClipOutput::Note(format!(
            "{} file(s) offered from the other computer were declined here",
            offer.files.len()
        )));
        outputs
    }

    pub fn abort_receive(&mut self) -> Vec<ClipOutput> {
        if let Some(id) = self.held_offer.as_ref().map(|held| held.offer.id) {
            return self.decline_files(id);
        }
        if !unsafe { core::dh_rs_xfer_is_receiving(self.xfer_const_ptr()) } {
            return Vec::new();
        }
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_cancel_rx(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
        };
        let mut outputs = self.render(&actions[..count]);
        outputs.push(ClipOutput::Note(
            "an arriving transfer was cancelled here; nothing partial is kept".to_owned(),
        ));
        outputs
    }

    pub fn abort_send(&mut self) -> Vec<ClipOutput> {
        self.clear_pending();
        self.outgoing_provider = None;
        if !unsafe { core::dh_rs_xfer_is_sending(self.xfer_const_ptr()) } {
            return Vec::new();
        }
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_cancel_tx(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
        };
        let mut outputs = self.render(&actions[..count]);
        outputs.push(ClipOutput::Note(
            "a transfer leaving this computer was cancelled here".to_owned(),
        ));
        outputs
    }

    pub fn capacity_changed(&mut self, megabytes: u8) -> Vec<ClipOutput> {
        let bytes = unsafe { core::dh_rs_clip_cap_bytes(megabytes) } as usize;
        self.cap_bytes = bytes;
        self.cap_megabytes = megabytes;
        if bytes == self.rx_buffer.len() {
            self.wanted_capacity = 0;
            return Vec::new();
        }
        let xfer = self.xfer_ptr();
        let replacement = replace_rx_buffer(
            unsafe { core::dh_rs_xfer_can_set_rx_buffer(self.xfer_const_ptr()) },
            bytes,
            |replacement| unsafe {
                core::dh_xfer_set_rx_buffer(xfer, replacement.as_mut_ptr(), replacement.len())
            },
        );
        if let Some(replacement) = replacement {
            self.rx_buffer = replacement;
            self.wanted_capacity = 0;
            return vec![ClipOutput::Note(format!(
                "the clipboard size cap is now {megabytes} MB"
            ))];
        }
        self.wanted_capacity = bytes;
        vec![ClipOutput::Note(format!(
            "the clipboard size cap changed to {megabytes} MB and will take effect when nothing is arriving"
        ))]
    }

    pub fn arriving(&self) -> Option<(u8, u64, u64)> {
        if !unsafe { core::dh_rs_xfer_is_receiving(self.xfer_const_ptr()) } {
            return None;
        }
        let promised = unsafe { core::dh_rs_xfer_delivered_len(self.xfer_const_ptr()) };
        let assembled =
            unsafe { core::dh_rs_xfer_rx_received(self.xfer_const_ptr()) } as u64 * 1024;
        let kind = unsafe { core::dh_rs_xfer_delivered_kind(self.xfer_const_ptr()) };
        Some((kind, assembled.min(promised), promised))
    }

    pub fn awaiting_decision(&self) -> Option<&FileOffer> {
        self.held_offer.as_ref().map(|held| &held.offer)
    }

    pub fn awaiting_send(&self) -> bool {
        unsafe { core::dh_rs_xfer_is_sending(self.xfer_const_ptr()) }
    }

    pub fn request_lazy_image(&mut self, id: u32) -> Vec<ClipOutput> {
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_request_lazy(self.xfer_ptr(), id, actions.as_mut_ptr(), actions.len())
        };
        self.render(&actions[..count])
    }

    pub fn lazy_image_was_replaced(&mut self, id: u32) -> Vec<ClipOutput> {
        if self.lazy_image_id != Some(id) {
            return Vec::new();
        }
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_cancel_rx(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
        };
        self.render(&actions[..count])
    }

    pub fn may_send(&self) -> bool {
        self.may_send
    }

    pub fn may_receive(&self) -> bool {
        self.may_receive
    }

    pub fn pump(&mut self) -> Vec<ClipOutput> {
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count =
            unsafe { core::dh_xfer_pump(self.xfer_ptr(), actions.as_mut_ptr(), actions.len()) };
        self.render(&actions[..count])
    }

    pub fn policy_changed(&mut self, flags: u8) -> Vec<ClipOutput> {
        let could_send = self.may_send;
        let could_receive = self.may_receive;
        self.may_send = flags & core::DH_CLIP_MAY_SEND != 0;
        self.may_receive = flags & core::DH_CLIP_MAY_RECEIVE != 0;

        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let mut outputs = Vec::new();
        if could_send && !self.may_send {
            self.clear_pending();
            self.tx_payload.clear();
            self.tx_meta.clear();
            self.outgoing_provider = None;
            self.reoffer_when_sealed = false;
            let count = unsafe {
                core::dh_xfer_cancel_tx(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
            };
            outputs.extend(self.render(&actions[..count]));
            outputs.push(ClipOutput::Note(
                "clipboard sending was turned off; anything in flight was abandoned".to_owned(),
            ));
        }
        if could_receive && !self.may_receive {
            let count = unsafe {
                core::dh_xfer_cancel_rx(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
            };
            outputs.extend(self.render(&actions[..count]));
            outputs.push(ClipOutput::Note(
                "clipboard receiving was turned off; anything in flight was abandoned".to_owned(),
            ));
        }
        outputs
    }

    pub fn session_ended(&mut self) -> Vec<ClipOutput> {
        let waiting = self.have_pending.then(|| {
            ClipOutput::Note(format!(
                "the session went away; {} copied here are still waiting for one that can carry them",
                self.describe_pending()
            ))
        });
        self.outgoing_provider = None;
        self.reoffer_when_sealed = false;
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_link_down(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
        };
        let mut outputs = self.render(&actions[..count]);
        if let Some(note) = waiting {
            outputs.insert(0, note);
        }
        self.tx_payload.clear();
        self.tx_meta.clear();
        unsafe {
            core::dh_seal_tx_init(self.seal_tx_ptr());
            core::dh_seal_rx_init(self.seal_rx_ptr());
        }
        outputs.retain(|output| !matches!(output, ClipOutput::Send { .. }));
        outputs
    }

    pub fn received(&mut self, kind: u8, body: &[u8]) -> Vec<ClipOutput> {
        match kind {
            DH_MSG_SEAL_OFFER => self.on_seal_offered(body),
            DH_MSG_SEAL_ACCEPT => self.on_seal_accepted(body),
            DH_MSG_SEAL_STALE => self.on_seal_stale(body),
            DH_MSG_CLIP_OFFER => self.on_offer(body),
            DH_MSG_CLIP_CHUNK => self.on_chunk(body),
            DH_MSG_CLIP_REQUEST => {
                let Some(id) = decode_id(body) else {
                    return vec![undecodable(kind)];
                };
                let awaiting =
                    unsafe { core::dh_rs_xfer_tx_awaiting_request(self.xfer_const_ptr()) };
                let retries = unsafe { core::dh_rs_xfer_tx_offer_retries(self.xfer_const_ptr()) };
                let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
                let count = unsafe {
                    core::dh_xfer_handle_request(
                        self.xfer_ptr(),
                        id,
                        actions.as_mut_ptr(),
                        actions.len(),
                    )
                };
                let mut outputs = self.render(&actions[..count]);
                outputs.extend(self.pump());
                if awaiting
                    && retries > 0
                    && !unsafe { core::dh_rs_xfer_tx_awaiting_request(self.xfer_const_ptr()) }
                {
                    outputs.push(ClipOutput::Note(format!(
                        "an offer succeeded after {retries} retry action(s) were produced"
                    )));
                }
                outputs
            }
            DH_MSG_CLIP_DONE => {
                let Some(id) = decode_id(body) else {
                    return vec![undecodable(kind)];
                };
                let mut actions = [DhXferAction::default(); 64];
                let count = unsafe {
                    core::dh_xfer_handle_done(
                        self.xfer_ptr(),
                        id,
                        actions.as_mut_ptr(),
                        actions.len(),
                    )
                };
                self.render(&actions[..count])
            }
            DH_MSG_CLIP_RECEIVED => {
                let Some(id) = decode_id(body) else {
                    return vec![undecodable(kind)];
                };
                let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
                let count = unsafe {
                    core::dh_xfer_handle_received(
                        self.xfer_ptr(),
                        id,
                        actions.as_mut_ptr(),
                        actions.len(),
                    )
                };
                self.render(&actions[..count])
            }
            DH_MSG_CLIP_CANCEL => {
                let Some(id) = decode_id(body) else {
                    return vec![undecodable(kind)];
                };
                let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
                let count = unsafe {
                    core::dh_xfer_handle_cancel(
                        self.xfer_ptr(),
                        id,
                        actions.as_mut_ptr(),
                        actions.len(),
                    )
                };
                self.render(&actions[..count])
            }
            DH_MSG_CLIP_RETRANSMIT => {
                let Some((id, seq)) = decode_retransmit(body) else {
                    return vec![undecodable(kind)];
                };
                let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
                let count = unsafe {
                    core::dh_xfer_handle_retransmit(
                        self.xfer_ptr(),
                        id,
                        seq,
                        actions.as_mut_ptr(),
                        actions.len(),
                    )
                };
                let mut outputs = self.render(&actions[..count]);
                outputs.extend(self.pump());
                outputs
            }
            DH_MSG_CLIP_CREDIT => {
                let Some((id, credits)) = decode_credit(body) else {
                    return vec![undecodable(kind)];
                };
                let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
                let count = unsafe {
                    core::dh_xfer_handle_credit(
                        self.xfer_ptr(),
                        id,
                        credits,
                        actions.as_mut_ptr(),
                        actions.len(),
                    )
                };
                let mut outputs = self.render(&actions[..count]);
                outputs.extend(self.pump());
                outputs
            }
            _ => vec![ClipOutput::Note(format!(
                "a clipboard message of type {kind} arrived, which this helper does not carry"
            ))],
        }
    }

    pub fn tick(&mut self, now_ms: u32, drops: Option<&core::DhDeviceDrops>) -> Vec<ClipOutput> {
        let mut outputs = Vec::new();
        let board = Self::drops_line(drops);

        if self.saw_arrival {
            self.saw_arrival = false;
            self.arrived_at = now_ms;
            self.have_arrived = true;
        }
        if self.have_arrived && now_ms.wrapping_sub(self.arrived_at) <= RECENT_ARRIVAL_MS {
            outputs.extend(self.announce_held());
            if let Some(message) = self.too_big_waiting.take() {
                outputs.push(ClipOutput::TellUser(message));
            }
        }

        let expired_offer = if let Some(held) = self.held_offer.as_mut()
            && held.announced
        {
            match held.since {
                Some(since) if now_ms.wrapping_sub(since) >= HOLD_TIMEOUT_MS => Some(held.offer.id),
                Some(_) => None,
                None => {
                    held.since = Some(now_ms);
                    None
                }
            }
        } else {
            None
        };
        if let Some(id) = expired_offer {
            outputs.extend(self.decline_files(id));
            outputs.push(ClipOutput::Note(format!(
                "a file offer went unanswered for {}s and was declined",
                HOLD_TIMEOUT_MS / 1000
            )));
        }

        let xfer = self.xfer_ptr();
        let replacement = replace_rx_buffer(
            self.wanted_capacity != 0
                && unsafe { core::dh_rs_xfer_can_set_rx_buffer(self.xfer_const_ptr()) },
            self.wanted_capacity,
            |replacement| unsafe {
                core::dh_xfer_set_rx_buffer(xfer, replacement.as_mut_ptr(), replacement.len())
            },
        );
        if let Some(replacement) = replacement {
            let megabytes = self.wanted_capacity / (1024 * 1024);
            self.rx_buffer = replacement;
            self.wanted_capacity = 0;
            outputs.push(ClipOutput::Note(format!(
                "the clipboard size cap that was waiting is now in force: {megabytes} MB"
            )));
        }

        if self.have_pending && self.seal_tx_live() {
            self.seal_waiting_timed = false;
            outputs.extend(self.start_pending_if_sealed());
        } else if !self.have_pending {
            self.seal_waiting_timed = false;
        } else if !self.seal_waiting_timed {
            self.seal_waiting_timed = true;
            self.seal_waiting_since = now_ms;
            self.seal_retry_since = now_ms;
        } else if now_ms.wrapping_sub(self.seal_waiting_since) >= STALL_TIMEOUT_MS {
            self.clear_pending();
            outputs.push(ClipOutput::Note(format!(
                "a copy waiting for a seal made no progress for {}s and was abandoned ({board})",
                STALL_TIMEOUT_MS / 1000
            )));
        } else if now_ms.wrapping_sub(self.seal_retry_since) >= SWEEP_DELAY_MS {
            self.seal_retry_since = now_ms;
            outputs.extend(self.resend_seal_offer());
        }

        if !unsafe { core::dh_rs_xfer_is_sending(self.xfer_const_ptr()) } {
            self.offer_retry_timed = false;
        } else if !self.offer_retry_timed || self.offer_retry_mark != self.tx_progress {
            self.offer_retry_timed = true;
            self.offer_retry_since = now_ms;
            self.offer_retry_mark = self.tx_progress;
            self.receipt_probe_since = now_ms;
        } else if unsafe { core::dh_rs_xfer_tx_awaiting_request(self.xfer_const_ptr()) }
            && now_ms.wrapping_sub(self.offer_retry_since) >= SWEEP_DELAY_MS
        {
            self.offer_retry_since = now_ms;
            let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
            let count = unsafe {
                core::dh_xfer_retry_offer(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
            };
            outputs.extend(self.render(&actions[..count]));
        } else if unsafe { core::dh_rs_xfer_tx_awaiting_receipt(self.xfer_const_ptr()) }
            && now_ms.wrapping_sub(self.offer_retry_since) >= RECEIPT_TIMEOUT_MS
        {
            unsafe {
                core::dh_xfer_expire_tx(self.xfer_ptr());
            }
            outputs.extend(self.render(&[]));
            outputs.push(ClipOutput::Note(
                "send receipt was not confirmed; retained payload released".to_owned(),
            ));
        } else if unsafe { core::dh_rs_xfer_tx_awaiting_receipt(self.xfer_const_ptr()) }
            && now_ms.wrapping_sub(self.receipt_probe_since) >= SWEEP_DELAY_MS
        {
            self.receipt_probe_since = now_ms;
            let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
            let count = unsafe {
                core::dh_xfer_retry_done(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
            };
            outputs.extend(self.render(&actions[..count]));
        }

        if !unsafe { core::dh_rs_xfer_is_receiving(self.xfer_const_ptr()) } {
            self.receiving_timed = false;
        } else {
            let received = unsafe { core::dh_rs_xfer_rx_received(self.xfer_const_ptr()) };
            if !self.receiving_timed || self.receiving_mark != received {
                self.receiving_timed = true;
                self.receiving_since = now_ms;
                self.swept_since = now_ms;
                self.receiving_mark = received;
            } else if now_ms.wrapping_sub(self.receiving_since) >= STALL_TIMEOUT_MS {
                let progress = self.progress_line();
                self.receiving_timed = false;
                let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
                let count = unsafe {
                    core::dh_xfer_cancel_rx(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
                };
                outputs.extend(self.render(&actions[..count]));
                outputs.push(ClipOutput::Note(format!(
                    "an arriving transfer made no progress for {}s and was abandoned ({progress}; {board}); nothing partial is ever written",
                    STALL_TIMEOUT_MS / 1000
                )));
            } else if now_ms.wrapping_sub(self.swept_since) >= SWEEP_DELAY_MS {
                self.swept_since = now_ms;
                outputs.extend(self.sweep());
            }
        }

        outputs
    }

    pub fn drops_line(drops: Option<&core::DhDeviceDrops>) -> String {
        let Some(drops) = drops else {
            return "the board has stated no drop totals".to_owned();
        };
        let named = drops.outq_priority + drops.outq_bad_header;
        let bulk = drops.outq.saturating_sub(named);
        let mut parts = Vec::new();
        for (name, count) in [
            ("reports not taken", drops.reports),
            ("from peer board", drops.inbound),
        ] {
            if count != 0 {
                parts.push(format!("{name} {count}"));
            }
        }
        if drops.outq != 0 {
            parts.push(format!(
                "outbound refused {} (priority {}, bulk {bulk}, bad header {})",
                drops.outq, drops.outq_priority, drops.outq_bad_header
            ));
        }
        for (name, count) in [
            ("not handed on", drops.unsent),
            ("peer orphan packets", drops.orphans),
            ("peer frames truncated", drops.truncated),
            ("relay queue refused", drops.relay_q),
        ] {
            if count != 0 {
                parts.push(format!("{name} {count}"));
            }
        }
        let losses = if parts.is_empty() {
            "board reports no drops".to_owned()
        } else {
            format!("board drops: {}", parts.join(", "))
        };
        format!(
            "{losses}; board inbound: {} report(s) in, {} frame(s) accepted, {} refused",
            drops.reports_in, drops.frames_in, drops.frames_refused
        )
    }

    fn sweep(&mut self) -> Vec<ClipOutput> {
        let mut actions = [DhXferAction::default(); 64];
        let count =
            unsafe { core::dh_xfer_sweep_rx(self.xfer_ptr(), actions.as_mut_ptr(), actions.len()) };
        let restarted = actions[..count]
            .iter()
            .any(|action| action.kind == DH_XFER_ACT_SEND_REQUEST);
        let named = actions[..count]
            .iter()
            .filter(|action| action.kind == DH_XFER_ACT_SEND_RETRANSMIT)
            .count();
        let mut outputs = self.render(&actions[..count]);
        let progress = self.progress_line();
        outputs.push(ClipOutput::Note(format!(
            "an arriving transfer made no progress for {}s; {} ({progress})",
            SWEEP_DELAY_MS / 1000,
            if restarted {
                "nothing has arrived at all, so it was asked for again".to_owned()
            } else {
                format!("{named} chunk(s) asked for again")
            }
        )));
        outputs
    }

    fn progress_line(&self) -> String {
        let mut parts = Vec::new();
        if unsafe { core::dh_rs_xfer_is_sending(self.xfer_const_ptr()) } {
            let next = unsafe { core::dh_rs_xfer_tx_next_seq(self.xfer_const_ptr()) };
            let chunks = unsafe { core::dh_rs_xfer_tx_chunks(self.xfer_const_ptr()) };
            let streaming = unsafe { core::dh_rs_xfer_tx_streaming(self.xfer_const_ptr()) };
            let retries = unsafe { core::dh_rs_xfer_tx_offer_retries(self.xfer_const_ptr()) };
            let asked = unsafe { core::dh_rs_xfer_tx_retx_asked(self.xfer_const_ptr()) };
            let sent = unsafe { core::dh_rs_xfer_tx_retx_sent(self.xfer_const_ptr()) };
            parts.push(format!(
                "sending {next}/{chunks} chunks{}, produced {retries} offer retries, asked for {asked} again and sent {sent}",
                if streaming { "" } else { ", never requested" }
            ));
        }
        if unsafe { core::dh_rs_xfer_is_receiving(self.xfer_const_ptr()) } {
            let received = unsafe { core::dh_rs_xfer_rx_received(self.xfer_const_ptr()) };
            let chunks = unsafe { core::dh_rs_xfer_rx_chunks(self.xfer_const_ptr()) };
            let asked = unsafe { core::dh_rs_xfer_rx_retx_asked(self.xfer_const_ptr()) };
            let answered = unsafe { core::dh_rs_xfer_rx_retx_answered(self.xfer_const_ptr()) };
            let duplicates = unsafe { core::dh_rs_xfer_rx_duplicate_offers(self.xfer_const_ptr()) };
            parts.push(format!(
                "receiving {received}/{chunks} chunks, asked for {asked} again and got {answered} back, observed {duplicates} duplicate offers"
            ));
        }
        if parts.is_empty() {
            "nothing in flight".to_owned()
        } else {
            parts.join(", ")
        }
    }

    fn start_pending_if_sealed(&mut self) -> Vec<ClipOutput> {
        if !self.have_pending {
            return Vec::new();
        }
        if !self.seal_tx_live() {
            let mut outputs = self.offer_seal();
            outputs.push(ClipOutput::Note(format!(
                "{} copied here are waiting for a seal before anything is offered",
                self.describe_pending()
            )));
            return outputs;
        }

        self.have_pending = false;
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        if self.pending_is_files {
            self.pending_is_files = false;
            self.outgoing_provider = self.pending_provider.take();
            self.tx_meta = std::mem::take(&mut self.pending_meta);
            self.tx_payload.clear();
            let count = self.pending_files.len();
            let total = self.pending_total;
            self.pending_files.clear();
            let meta_len = u16::try_from(self.tx_meta.len()).unwrap_or(u16::MAX);
            let action_count = unsafe {
                core::dh_xfer_offer(
                    self.xfer_ptr(),
                    ClipKind::Files as u8,
                    self.tx_meta.as_ptr(),
                    meta_len,
                    std::ptr::null(),
                    total,
                    actions.as_mut_ptr(),
                    actions.len(),
                )
            };
            let mut outputs = self.render(&actions[..action_count]);
            outputs.push(ClipOutput::Note(format!(
                "{count} file(s), {total} bytes, were offered without being read"
            )));
            return outputs;
        }

        let payload = std::mem::take(&mut self.pending);
        let count = unsafe {
            core::dh_xfer_offer(
                self.xfer_ptr(),
                self.pending_kind as u8,
                std::ptr::null(),
                0,
                payload.as_ptr(),
                payload.len() as u64,
                actions.as_mut_ptr(),
                actions.len(),
            )
        };
        self.tx_payload = payload;
        self.render(&actions[..count])
    }

    fn describe_pending(&self) -> String {
        if self.pending_is_files {
            format!(
                "{} file(s), {} bytes",
                self.pending_files.len(),
                self.pending_total
            )
        } else {
            format!("{} bytes", self.pending.len())
        }
    }

    fn clear_pending(&mut self) {
        self.have_pending = false;
        self.pending_is_files = false;
        self.pending.clear();
        self.pending_files.clear();
        self.pending_meta.clear();
        self.pending_total = 0;
        self.pending_provider = None;
        self.seal_waiting_timed = false;
    }

    fn offer_seal(&mut self) -> Vec<ClipOutput> {
        if self.seal_tx_offered() {
            return Vec::new();
        }
        self.resend_seal_offer()
    }

    fn resend_seal_offer(&mut self) -> Vec<ClipOutput> {
        let retry = self.seal_tx_offered();
        let mut out = [0u8; DH_SEAL_EXCHANGE_LEN];
        let mut written = 0;
        let entropy = self.entropy_handle();
        let rc = unsafe {
            core::dh_seal_offer(
                self.seal_tx_ptr(),
                &entropy,
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            )
        };
        if rc == 0 && written <= out.len() {
            let mut outputs = vec![ClipOutput::Send {
                kind: DH_MSG_SEAL_OFFER,
                body: out[..written].to_vec(),
            }];
            if !retry {
                outputs.push(ClipOutput::Note(
                    "offering a seal so this end can send".to_owned(),
                ));
            }
            return outputs;
        }

        self.clear_pending();
        vec![ClipOutput::Note(format!(
            "a seal could not be offered (error {rc}), so nothing can be sent"
        ))]
    }

    fn on_seal_offered(&mut self, body: &[u8]) -> Vec<ClipOutput> {
        let mut reply = [0u8; DH_SEAL_EXCHANGE_LEN];
        let mut written = 0;
        let mut fresh = false;
        let rx = self.seal_rx_ptr();
        let entropy = self.entropy_handle();
        let rc = unsafe {
            core::dh_seal_accept(
                rx,
                &entropy,
                body.as_ptr(),
                body.len(),
                reply.as_mut_ptr(),
                reply.len(),
                &mut written,
                &mut fresh,
            )
        };
        if rc != 0 || written > reply.len() {
            return vec![ClipOutput::Note(format!(
                "a seal offer could not be accepted: error {rc}"
            ))];
        }

        let mut outputs = vec![ClipOutput::Send {
            kind: DH_MSG_SEAL_ACCEPT,
            body: reply[..written].to_vec(),
        }];
        if fresh {
            let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
            let count = unsafe {
                core::dh_xfer_rx_seal_replaced(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
            };
            outputs.extend(self.render(&actions[..count]));
        }
        outputs
    }

    fn on_seal_accepted(&mut self, body: &[u8]) -> Vec<ClipOutput> {
        let rc =
            unsafe { core::dh_seal_tx_accepted(self.seal_tx_ptr(), body.as_ptr(), body.len()) };
        if rc != 0 {
            return vec![ClipOutput::Note(format!(
                "a seal accept could not be used: error {rc}"
            ))];
        }

        let mut outputs = if self.reoffer_when_sealed && !self.have_pending {
            self.reoffer_when_sealed = false;
            self.reoffer()
        } else {
            self.start_pending_if_sealed()
        };
        outputs.push(ClipOutput::Note(
            "the seal is live; this end can send now".to_owned(),
        ));
        outputs
    }

    fn on_seal_stale(&mut self, body: &[u8]) -> Vec<ClipOutput> {
        let mut seal_id = 0;
        let decoded =
            unsafe { core::dh_seal_decode_stale(body.as_ptr(), body.len(), &mut seal_id) };
        if !decoded {
            return vec![ClipOutput::Note("a SEAL_STALE would not decode".to_owned())];
        }
        if !unsafe { core::dh_seal_tx_stale(self.seal_tx_ptr(), seal_id) } {
            return Vec::new();
        }

        if !self.have_pending {
            let mut offer = DhClipOffer {
                id: 0,
                kind: 0,
                total: 0,
                meta: std::ptr::null(),
                meta_len: 0,
            };
            if !unsafe { core::dh_xfer_offer_info(self.xfer_const_ptr(), &mut offer) } {
                return vec![ClipOutput::Note(
                    "the far helper lost the seal; nothing was waiting on it".to_owned(),
                )];
            }
            self.reoffer_when_sealed = true;
        }
        let mut outputs = self.offer_seal();
        outputs.push(ClipOutput::Note(
            "the far helper lost the seal; offering a fresh one".to_owned(),
        ));
        outputs
    }

    fn reoffer(&mut self) -> Vec<ClipOutput> {
        let mut current = DhClipOffer {
            id: 0,
            kind: 0,
            total: 0,
            meta: std::ptr::null(),
            meta_len: 0,
        };
        if !unsafe { core::dh_xfer_offer_info(self.xfer_const_ptr(), &mut current) } {
            return Vec::new();
        }
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let lazy = self.outgoing_provider.is_some() && self.tx_payload.is_empty();
        if !lazy && self.tx_payload.is_empty() {
            return Vec::new();
        }
        let count = unsafe {
            core::dh_xfer_offer(
                self.xfer_ptr(),
                current.kind,
                if lazy {
                    self.tx_meta.as_ptr()
                } else {
                    std::ptr::null()
                },
                if lazy {
                    u16::try_from(self.tx_meta.len()).unwrap_or(u16::MAX)
                } else {
                    0
                },
                if lazy {
                    std::ptr::null()
                } else {
                    self.tx_payload.as_ptr()
                },
                current.total,
                actions.as_mut_ptr(),
                actions.len(),
            )
        };
        self.render(&actions[..count])
    }

    fn on_offer(&mut self, body: &[u8]) -> Vec<ClipOutput> {
        if !self.may_receive {
            let mut head = DhClipOfferHead::default();
            let decoded =
                unsafe { core::dh_clip_decode_offer_head(body.as_ptr(), body.len(), &mut head) };
            if !decoded {
                return vec![ClipOutput::Note("an offer would not decode".to_owned())];
            }
            return vec![
                send_id(DH_MSG_CLIP_CANCEL, head.id),
                ClipOutput::Note(
                    "an offer was refused: the board has clipboard receiving turned off in this direction"
                        .to_owned(),
                ),
            ];
        }

        let mut plain = vec![0u8; MAX_BODY];
        let mut offer = DhClipOffer {
            id: 0,
            kind: 0,
            total: 0,
            meta: std::ptr::null(),
            meta_len: 0,
        };
        let rx = self.seal_rx_const_ptr();
        let aead = self.aead_ptr();
        let rc = unsafe {
            core::dh_seal_open_offer(
                rx,
                aead,
                body.as_ptr(),
                body.len(),
                plain.as_mut_ptr(),
                plain.len(),
                &mut offer,
            )
        };
        if rc == DH_SEAL_ERR_UNKNOWN_ID {
            return self.stale_reply(DH_MSG_CLIP_OFFER, body);
        }
        if rc != 0 {
            return vec![ClipOutput::Note(format!(
                "an offer could not be opened: error {rc}"
            ))];
        }

        if offer.kind == ClipKind::Files as u8 {
            return self.on_file_offer(&offer);
        }

        let had_offer = unsafe { core::dh_rs_xfer_rx_has_offer(self.xfer_const_ptr()) };
        let previous_id = unsafe { core::dh_rs_xfer_rx_offer_id(self.xfer_const_ptr()) };
        let lazy = offer.kind == ClipKind::Png as u8 && offer.total > EAGER_IMAGE_THRESHOLD;
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            if lazy {
                core::dh_xfer_handle_offer_lazy(
                    self.xfer_ptr(),
                    &offer,
                    actions.as_mut_ptr(),
                    actions.len(),
                )
            } else {
                core::dh_xfer_handle_offer(
                    self.xfer_ptr(),
                    &offer,
                    actions.as_mut_ptr(),
                    actions.len(),
                )
            }
        };
        let mut outputs = self.render(&actions[..count]);
        let accepted_lazy = lazy
            && unsafe {
                core::dh_rs_xfer_rx_is_held(self.xfer_const_ptr())
                    && core::dh_rs_xfer_rx_offer_id(self.xfer_const_ptr()) == offer.id
            };
        if lazy {
            let protocol_error = outputs
                .iter()
                .any(|output| matches!(output, ClipOutput::ProtocolError(_)));
            let duplicate = accepted_lazy && had_offer && previous_id == offer.id;
            let disposition = if protocol_error {
                "conflict"
            } else if !accepted_lazy {
                "rejected"
            } else if duplicate {
                "duplicate"
            } else {
                "new"
            };
            let duplicates = unsafe { core::dh_rs_xfer_rx_duplicate_offers(self.xfer_const_ptr()) };
            if !duplicate || duplicates == 1 {
                outputs.push(ClipOutput::Note(format!(
                    "[clipboard-debug] lazy offer id={} bytes={} disposition={disposition} previous_id={}",
                    offer.id,
                    offer.total,
                    if had_offer { previous_id } else { 0 }
                )));
            }
        }
        if accepted_lazy && (!had_offer || previous_id != offer.id) {
            self.lazy_image_id = Some(offer.id);
            outputs.push(ClipOutput::LazyImage {
                transfer_id: offer.id,
                total: offer.total,
            });
        }
        if !had_offer
            || unsafe { core::dh_rs_xfer_rx_offer_id(self.xfer_const_ptr()) } != previous_id
        {
            self.receiving_timed = false;
        }
        outputs
    }

    fn on_file_offer(&mut self, offer: &DhClipOffer) -> Vec<ClipOutput> {
        let meta = unsafe { bytes_or_empty(offer.meta, offer.meta_len as usize) };
        let Some((files, listed)) = decode_file_list(meta) else {
            return vec![
                send_id(DH_MSG_CLIP_CANCEL, offer.id),
                ClipOutput::Note(
                    "a file offer named files this helper will not write, so it was refused"
                        .to_owned(),
                ),
            ];
        };
        if listed != offer.total {
            return vec![
                send_id(DH_MSG_CLIP_CANCEL, offer.id),
                ClipOutput::Note(format!(
                    "a file offer promised {} bytes and listed {listed}, so it was refused",
                    offer.total
                )),
            ];
        }
        if let Some(held) = &self.held_offer
            && held.offer.id == offer.id
            && held.offer.total == offer.total
            && held.offer.files == files
        {
            return Vec::new();
        }

        self.too_big_waiting = None;
        let had_offer = unsafe { core::dh_rs_xfer_rx_has_offer(self.xfer_const_ptr()) };
        let previous_id = unsafe { core::dh_rs_xfer_rx_offer_id(self.xfer_const_ptr()) };
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_handle_offer_lazy(
                self.xfer_ptr(),
                offer,
                actions.as_mut_ptr(),
                actions.len(),
            )
        };
        let mut outputs = self.render(&actions[..count]);
        let held = unsafe {
            core::dh_rs_xfer_rx_is_held(self.xfer_const_ptr())
                && core::dh_rs_xfer_rx_offer_id(self.xfer_const_ptr()) == offer.id
        };
        if !held {
            let cap = self.rx_buffer.len();
            if offer.total > cap as u64 {
                let cap_mb = cap / (1024 * 1024);
                let what = if files.len() == 1 {
                    files[0].name.clone()
                } else {
                    format!("{} files", files.len())
                };
                outputs.push(ClipOutput::Note(format!(
                    "{} file(s), {} bytes, are over the {cap_mb} MB size cap; the user is told when they arrive",
                    files.len(),
                    offer.total
                )));
                self.too_big_waiting = Some(format!(
                    "{what} is {} MB, larger than the {cap_mb} MB clipboard limit, so it was not brought over. Raise the limit on the board's config page.",
                    offer.total / (1024 * 1024)
                ));
            }
            return outputs;
        }

        let new_offer = !had_offer || previous_id != offer.id;
        self.receiving_timed &= new_offer;
        self.swept_since *= u32::from(!new_offer);

        if offer.total <= FILE_PROMPT_THRESHOLD {
            let count = unsafe {
                core::dh_xfer_request_lazy(
                    self.xfer_ptr(),
                    offer.id,
                    actions.as_mut_ptr(),
                    actions.len(),
                )
            };
            outputs.extend(self.render(&actions[..count]));
            outputs.push(ClipOutput::Note(format!(
                "{} file(s), {} bytes, are under the {} MB line, so they were taken without asking",
                files.len(),
                offer.total,
                FILE_PROMPT_THRESHOLD / (1024 * 1024)
            )));
        } else {
            self.held_offer = Some(HeldOffer {
                offer: FileOffer {
                    id: offer.id,
                    total: offer.total,
                    files,
                },
                announced: false,
                since: None,
            });
            outputs.push(ClipOutput::Note(format!(
                "{} file(s), {} bytes, are held for acceptance",
                self.held_offer
                    .as_ref()
                    .expect("just stored")
                    .offer
                    .files
                    .len(),
                offer.total
            )));
        }
        outputs
    }

    fn on_chunk(&mut self, body: &[u8]) -> Vec<ClipOutput> {
        if !self.may_receive {
            return Vec::new();
        }

        let mut plain = vec![0u8; MAX_BODY];
        let mut chunk = DhClipChunk {
            id: 0,
            seq: 0,
            crc32: 0,
            data: std::ptr::null(),
            data_len: 0,
        };
        let rx = self.seal_rx_const_ptr();
        let aead = self.aead_ptr();
        let rc = unsafe {
            core::dh_seal_open_chunk(
                rx,
                aead,
                body.as_ptr(),
                body.len(),
                plain.as_mut_ptr(),
                plain.len(),
                &mut chunk,
            )
        };
        if rc == DH_SEAL_ERR_UNKNOWN_ID {
            return self.stale_reply(DH_MSG_CLIP_CHUNK, body);
        }
        if rc != 0 {
            return vec![ClipOutput::Note(format!(
                "a chunk could not be opened: error {rc}"
            ))];
        }

        let before = unsafe { core::dh_rs_xfer_rx_received(self.xfer_const_ptr()) };
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_handle_chunk(self.xfer_ptr(), &chunk, actions.as_mut_ptr(), actions.len())
        };
        let mut outputs = self.render(&actions[..count]);
        let after = unsafe { core::dh_rs_xfer_rx_received(self.xfer_const_ptr()) };
        if after == before {
            outputs.push(ClipOutput::Note(format!(
                "chunk {} of transfer {} opened but the transfer machine refused it ({})",
                chunk.seq,
                chunk.id,
                self.progress_line()
            )));
        }
        outputs
    }

    fn stale_reply(&mut self, frame_kind: u8, body: &[u8]) -> Vec<ClipOutput> {
        self.stale_reply_with(frame_kind, body, |seal_id, out, cap| unsafe {
            core::dh_seal_encode_stale(seal_id, out, cap)
        })
    }

    fn stale_reply_with(
        &mut self,
        frame_kind: u8,
        body: &[u8],
        encode_stale: impl FnOnce(u32, *mut u8, usize) -> i32,
    ) -> Vec<ClipOutput> {
        let mut seal_id = 0;
        let found =
            unsafe { core::dh_seal_peek_id(frame_kind, body.as_ptr(), body.len(), &mut seal_id) };
        if !found {
            return vec![ClipOutput::Note(
                "a sealed message would not decode".to_owned(),
            )];
        }
        let Some(body) = encode_stale_reply(|out, cap| encode_stale(seal_id, out, cap)) else {
            return vec![ClipOutput::Note("a SEAL_STALE would not encode".to_owned())];
        };
        vec![ClipOutput::Send {
            kind: DH_MSG_SEAL_STALE,
            body,
        }]
    }

    fn render(&mut self, actions: &[DhXferAction]) -> Vec<ClipOutput> {
        let mut outputs = Vec::new();
        for action in actions {
            match action.kind {
                DH_XFER_ACT_SEND_OFFER => {
                    self.tx_progress = self.tx_progress.wrapping_add(1);
                    outputs.extend(self.sealed_offer());
                }
                DH_XFER_ACT_SEND_OFFER_RETRY => {
                    outputs.extend(self.sealed_offer());
                }
                DH_XFER_ACT_SEND_CHUNK => {
                    self.tx_progress = self.tx_progress.wrapping_add(1);
                    outputs.extend(self.sealed_chunk(action.seq));
                }
                DH_XFER_ACT_SEND_DONE | DH_XFER_ACT_SEND_DONE_RETRY => {
                    if action.kind == DH_XFER_ACT_SEND_DONE {
                        self.tx_progress = self.tx_progress.wrapping_add(1);
                    }
                    outputs.push(send_id(DH_MSG_CLIP_DONE, action.id));
                }
                DH_XFER_ACT_SEND_REQUEST => {
                    outputs.push(send_id(DH_MSG_CLIP_REQUEST, action.id));
                }
                DH_XFER_ACT_SEND_RETRANSMIT => {
                    outputs.push(send_retransmit(action.id, action.seq));
                }
                DH_XFER_ACT_SEND_CREDIT => {
                    outputs.push(send_credit(action.id, action.credits));
                }
                DH_XFER_ACT_SEND_CANCEL => {
                    outputs.push(send_id(DH_MSG_CLIP_CANCEL, action.id));
                }
                DH_XFER_ACT_SEND_RECEIVED => {
                    outputs.push(send_id(DH_MSG_CLIP_RECEIVED, action.id));
                }
                DH_XFER_ACT_DELIVERED => {
                    if self.lazy_image_id == Some(action.id) {
                        self.lazy_image_id = None;
                    }
                    let kind = unsafe { core::dh_rs_xfer_delivered_kind(self.xfer_const_ptr()) };
                    let length = unsafe { core::dh_rs_xfer_delivered_len(self.xfer_const_ptr()) };
                    let bounded = usize::try_from(length)
                        .unwrap_or(usize::MAX)
                        .min(self.rx_buffer.len());
                    if kind == ClipKind::Files as u8 {
                        outputs.extend(self.deliver_files(bounded));
                    } else {
                        outputs.push(ClipOutput::Deliver {
                            kind: clip_kind(kind),
                            bytes: self.rx_buffer[..bounded].to_vec(),
                        });
                    }
                    let duplicates =
                        unsafe { core::dh_rs_xfer_rx_duplicate_offers(self.xfer_const_ptr()) };
                    if duplicates > 0 {
                        outputs.push(ClipOutput::Note(format!(
                            "a transfer completed after {duplicates} duplicate offer(s) were observed"
                        )));
                    }
                }
                DH_XFER_ACT_NEED_DATA => {
                    outputs.extend(self.provide_lazy_payload());
                }
                DH_XFER_ACT_FAILED => {
                    if self.lazy_image_id == Some(action.id) {
                        self.lazy_image_id = None;
                        outputs.push(ClipOutput::CancelLazyImage {
                            transfer_id: action.id,
                        });
                    }
                    let still_sending =
                        unsafe { core::dh_rs_xfer_is_sending(self.xfer_const_ptr()) };
                    self.outgoing_provider = still_sending
                        .then_some(self.outgoing_provider.take())
                        .flatten();
                    outputs.push(ClipOutput::Note(format!(
                        "transfer {} was abandoned: {}",
                        action.id,
                        fail_reason(action.reason)
                    )));
                }
                DH_XFER_ACT_PROTOCOL_ERROR => {
                    outputs.push(ClipOutput::ProtocolError(format!(
                        "offer {} reused immutable identity with different content",
                        action.id
                    )));
                }
                unknown => {
                    outputs.push(ClipOutput::Note(format!(
                        "the transfer core produced action {unknown}, which this helper does not carry"
                    )));
                }
            }
        }
        if !unsafe { core::dh_rs_xfer_is_sending(self.xfer_const_ptr()) } {
            self.tx_payload.clear();
            self.tx_meta.clear();
            self.outgoing_provider = None;
        }
        outputs.extend(self.sync_held());
        outputs
    }

    fn announce_held(&mut self) -> Vec<ClipOutput> {
        let Some(held) = self.held_offer.as_mut() else {
            return Vec::new();
        };
        if held.announced {
            return Vec::new();
        }
        held.announced = true;
        vec![ClipOutput::FileOffer(held.offer.clone())]
    }

    fn sync_held(&mut self) -> Vec<ClipOutput> {
        let Some(held) = self.held_offer.as_ref() else {
            return Vec::new();
        };
        let still_held = unsafe {
            core::dh_rs_xfer_rx_is_held(self.xfer_const_ptr())
                && core::dh_rs_xfer_rx_offer_id(self.xfer_const_ptr()) == held.offer.id
        };
        if still_held {
            return Vec::new();
        }
        let id = self
            .held_offer
            .take()
            .expect("held offer checked above")
            .offer
            .id;
        vec![ClipOutput::FileOfferWithdrawn { transfer_id: id }]
    }

    fn provide_lazy_payload(&mut self) -> Vec<ClipOutput> {
        let Some(mut provider) = self.outgoing_provider.take() else {
            let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
            let count = unsafe {
                core::dh_xfer_provide_fail(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
            };
            let mut outputs = vec![ClipOutput::Note(
                "a lazy payload was asked for and this end promised none".to_owned(),
            )];
            outputs.extend(self.render(&actions[..count]));
            return outputs;
        };

        let mut payload = Vec::new();
        let read = provider(&mut payload);
        let mut current = DhClipOffer {
            id: 0,
            kind: 0,
            total: 0,
            meta: std::ptr::null(),
            meta_len: 0,
        };
        let promised = if unsafe { core::dh_xfer_offer_info(self.xfer_const_ptr(), &mut current) } {
            current.total
        } else {
            0
        };

        if !read || payload.len() as u64 != promised {
            let note = if read {
                format!(
                    "the copied files were {} bytes and {promised} were offered, so the transfer was abandoned rather than sent short",
                    payload.len()
                )
            } else {
                "the copied files could not be read, so the transfer was abandoned rather than sent short"
                    .to_owned()
            };
            let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
            let count = unsafe {
                core::dh_xfer_provide_fail(self.xfer_ptr(), actions.as_mut_ptr(), actions.len())
            };
            let mut outputs = vec![ClipOutput::Note(note)];
            outputs.extend(self.render(&actions[..count]));
            return outputs;
        }

        self.tx_payload = payload;
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_provide(
                self.xfer_ptr(),
                self.tx_payload.as_ptr(),
                actions.as_mut_ptr(),
                actions.len(),
            )
        };
        let mut outputs = vec![ClipOutput::Note(format!(
            "the copied files were read: {} bytes",
            self.tx_payload.len()
        ))];
        outputs.extend(self.render(&actions[..count]));
        outputs
    }

    fn deliver_files(&mut self, received: usize) -> Vec<ClipOutput> {
        let mut meta_len = 0u16;
        let meta = unsafe { core::dh_rs_xfer_delivered_meta(self.xfer_const_ptr(), &mut meta_len) };
        let meta = unsafe { bytes_or_empty(meta, meta_len as usize) };
        let Some((files, listed)) = decode_file_list(meta) else {
            return vec![ClipOutput::Note(
                "a file payload arrived with no list to split it by; nothing was written"
                    .to_owned(),
            )];
        };
        if listed != received as u64 {
            return vec![ClipOutput::Note(format!(
                "a file payload of {received} bytes did not match the {listed} its list named; nothing was written"
            ))];
        }
        let file_count = files.len();
        let bytes = self.rx_buffer[..received].to_vec();
        vec![
            ClipOutput::DeliverFiles(FileDelivery { files, bytes }),
            ClipOutput::Note(format!(
                "{} file(s), {received} bytes, arrived whole",
                file_count
            )),
        ]
    }

    fn sealed_offer(&mut self) -> Vec<ClipOutput> {
        let mut offer = DhClipOffer {
            id: 0,
            kind: 0,
            total: 0,
            meta: std::ptr::null(),
            meta_len: 0,
        };
        if !unsafe { core::dh_xfer_offer_info(self.xfer_const_ptr(), &mut offer) } {
            return vec![ClipOutput::Note(
                "an offer was asked for with no transfer in flight".to_owned(),
            )];
        }
        let mut out = vec![0u8; MAX_BODY];
        let mut written = 0;
        let tx = self.seal_tx_ptr();
        let aead = self.aead_ptr();
        let rc = unsafe {
            core::dh_seal_encode_offer(tx, aead, &offer, out.as_mut_ptr(), out.len(), &mut written)
        };
        if rc != 0 {
            return vec![ClipOutput::Note(format!(
                "an offer could not be sealed: error {rc}"
            ))];
        }
        out.truncate(written);
        vec![ClipOutput::Send {
            kind: DH_MSG_CLIP_OFFER,
            body: out,
        }]
    }

    fn sealed_chunk(&mut self, seq: u32) -> Vec<ClipOutput> {
        let mut chunk = DhClipChunk {
            id: 0,
            seq: 0,
            crc32: 0,
            data: std::ptr::null(),
            data_len: 0,
        };
        if !unsafe { core::dh_xfer_chunk_at(self.xfer_const_ptr(), seq, &mut chunk) } {
            return vec![ClipOutput::Note(format!(
                "chunk {seq} was asked for and there is no such chunk"
            ))];
        }
        let mut out = vec![0u8; MAX_BODY];
        let mut written = 0;
        let tx = self.seal_tx_ptr();
        let aead = self.aead_ptr();
        let rc = unsafe {
            core::dh_seal_encode_chunk(tx, aead, &chunk, out.as_mut_ptr(), out.len(), &mut written)
        };
        if rc != 0 {
            return vec![ClipOutput::Note(format!(
                "chunk {seq} could not be sealed: error {rc}"
            ))];
        }
        out.truncate(written);
        vec![ClipOutput::Send {
            kind: DH_MSG_CLIP_CHUNK,
            body: out,
        }]
    }

    fn seal_tx_live(&self) -> bool {
        unsafe { core::dh_rs_seal_tx_live(&*self.seal_tx as *const DhSealTx as *const c_void) }
    }

    fn seal_tx_offered(&self) -> bool {
        unsafe { core::dh_rs_seal_tx_offered(&*self.seal_tx as *const DhSealTx as *const c_void) }
    }

    fn seal_tx_ptr(&mut self) -> *mut c_void {
        (&mut *self.seal_tx) as *mut DhSealTx as *mut c_void
    }

    fn seal_rx_ptr(&mut self) -> *mut c_void {
        (&mut *self.seal_rx) as *mut DhSealRx as *mut c_void
    }

    fn seal_rx_const_ptr(&self) -> *const c_void {
        (&*self.seal_rx) as *const DhSealRx as *const c_void
    }

    fn aead_ptr(&self) -> *const DhSealAead {
        &*self.aead
    }

    fn xfer_ptr(&mut self) -> *mut c_void {
        (&mut *self.xfer) as *mut DhXfer as *mut c_void
    }

    fn xfer_const_ptr(&self) -> *const c_void {
        (&*self.xfer) as *const DhXfer as *const c_void
    }

    fn entropy_handle(&mut self) -> DhSealEntropy {
        DhSealEntropy {
            ctx: (&mut self.entropy) as *mut Box<dyn FnMut(&mut [u8])> as *mut c_void,
            draw: Some(draw_entropy),
        }
    }
}

fn clip_kind(kind: u8) -> ClipKind {
    match kind {
        0 => ClipKind::Text,
        1 => ClipKind::Png,
        2 => ClipKind::Files,
        3 => ClipKind::Bundle,
        other => panic!("shared core delivered unknown clipboard kind {other}"),
    }
}

fn fail_reason(reason: u8) -> &'static str {
    match reason {
        0 => "it was cancelled",
        1 => "the session went away",
        2 => "the payload could not be produced",
        3 => "the far helper started a fresh seal",
        _ => "an unrecorded reason",
    }
}

fn undecodable(kind: u8) -> ClipOutput {
    ClipOutput::Note(format!(
        "a clipboard message of type {kind} would not decode"
    ))
}

fn encode_id(id: u32) -> Vec<u8> {
    let mut body = [0u8; 4];
    let written = unsafe { core::dh_clip_encode_id(id, body.as_mut_ptr(), body.len()) };
    assert_eq!(written, 4);
    body.to_vec()
}

fn decode_id(body: &[u8]) -> Option<u32> {
    let mut id = 0;
    unsafe { core::dh_clip_decode_id(body.as_ptr(), body.len(), &mut id) }.then_some(id)
}

fn send_id(kind: u8, id: u32) -> ClipOutput {
    ClipOutput::Send {
        kind,
        body: encode_id(id),
    }
}

fn send_credit(id: u32, credits: u16) -> ClipOutput {
    let mut body = [0u8; 6];
    let written =
        unsafe { core::dh_clip_encode_credit(id, credits, body.as_mut_ptr(), body.len()) };
    assert_eq!(written, 6);
    ClipOutput::Send {
        kind: DH_MSG_CLIP_CREDIT,
        body: body.to_vec(),
    }
}

fn decode_credit(body: &[u8]) -> Option<(u32, u16)> {
    let mut id = 0;
    let mut credits = 0;
    unsafe { core::dh_clip_decode_credit(body.as_ptr(), body.len(), &mut id, &mut credits) }
        .then_some((id, credits))
}

fn send_retransmit(id: u32, seq: u32) -> ClipOutput {
    let mut body = [0u8; 8];
    let written =
        unsafe { core::dh_clip_encode_retransmit(id, seq, body.as_mut_ptr(), body.len()) };
    assert_eq!(written, 8);
    ClipOutput::Send {
        kind: DH_MSG_CLIP_RETRANSMIT,
        body: body.to_vec(),
    }
}

fn decode_retransmit(body: &[u8]) -> Option<(u32, u32)> {
    let mut id = 0;
    let mut seq = 0;
    unsafe { core::dh_clip_decode_retransmit(body.as_ptr(), body.len(), &mut id, &mut seq) }
        .then_some((id, seq))
}

fn encode_file_list(files: &[FileEntry]) -> Option<Vec<u8>> {
    if files.is_empty() || files.len() > core::DH_FILE_LIST_MAX {
        return None;
    }
    let mut entries = Vec::with_capacity(files.len());
    for file in files {
        let name_len = u16::try_from(file.name.len()).ok()?;
        entries.push(DhFileEntry {
            name: file.name.as_ptr().cast::<c_char>(),
            name_len,
            size: file.size,
        });
    }
    let mut out = vec![0u8; unsafe { core::dh_rs_file_list_encode_max() } as usize];
    let written = unsafe {
        core::dh_file_list_encode(
            entries.as_ptr(),
            entries.len() as u16,
            out.as_mut_ptr().cast::<c_char>(),
            out.len(),
        )
    };
    if written <= 0 {
        return None;
    }
    out.truncate(written as usize);
    Some(out)
}

fn decode_file_list(meta: &[u8]) -> Option<(Vec<FileEntry>, u64)> {
    let mut decoded = DhFileList::default();
    let ok = unsafe {
        core::dh_file_list_decode(meta.as_ptr().cast::<c_char>(), meta.len(), &mut decoded)
    };
    if !ok {
        return None;
    }
    owned_file_list(&decoded)
}

fn owned_file_list(decoded: &DhFileList) -> Option<(Vec<FileEntry>, u64)> {
    let mut files = Vec::with_capacity(decoded.count as usize);
    for entry in &decoded.entries[..decoded.count as usize] {
        if entry.name.is_null() {
            return None;
        }
        let bytes =
            unsafe { std::slice::from_raw_parts(entry.name.cast::<u8>(), entry.name_len as usize) };
        files.push(FileEntry {
            name: String::from_utf8(bytes.to_vec()).ok()?,
            size: entry.size,
        });
    }
    Some((files, decoded.total))
}

unsafe extern "C" fn aead_seal(
    ctx: *mut c_void,
    key: *const u8,
    nonce: *const u8,
    aad: *const u8,
    aad_len: usize,
    plaintext: *const u8,
    plaintext_len: usize,
    ciphertext: *mut u8,
    tag: *mut u8,
) -> bool {
    let callbacks = unsafe { &mut *(ctx as *mut AeadCallbacks) };
    let key = unsafe { &*(key as *const [u8; 32]) };
    let nonce = unsafe { &*(nonce as *const [u8; 12]) };
    let aad = unsafe { bytes_or_empty(aad, aad_len) };
    // The C seal layer encrypts in place. Snapshot before creating the mutable
    // destination so the provider never receives overlapping Rust references.
    let mut plaintext = unsafe { bytes_or_empty(plaintext, plaintext_len) }.to_vec();
    let ciphertext = unsafe { std::slice::from_raw_parts_mut(ciphertext, plaintext_len) };
    let tag = unsafe { &mut *(tag as *mut [u8; 16]) };
    let sealed = callbacks
        .provider
        .as_mut()
        .is_some_and(|provider| provider.seal(key, nonce, aad, &plaintext, ciphertext, tag));
    plaintext.fill(0);
    sealed
}

unsafe extern "C" fn aead_open(
    ctx: *mut c_void,
    key: *const u8,
    nonce: *const u8,
    aad: *const u8,
    aad_len: usize,
    ciphertext: *const u8,
    ciphertext_len: usize,
    tag: *const u8,
    plaintext: *mut u8,
) -> bool {
    let callbacks = unsafe { &mut *(ctx as *mut AeadCallbacks) };
    let key = unsafe { &*(key as *const [u8; 32]) };
    let nonce = unsafe { &*(nonce as *const [u8; 12]) };
    let aad = unsafe { bytes_or_empty(aad, aad_len) };
    let ciphertext = unsafe { bytes_or_empty(ciphertext, ciphertext_len) };
    let tag = unsafe { &*(tag as *const [u8; 16]) };
    let plaintext = unsafe { std::slice::from_raw_parts_mut(plaintext, ciphertext_len) };
    let opened = callbacks
        .provider
        .as_mut()
        .is_some_and(|provider| provider.open(key, nonce, aad, ciphertext, tag, plaintext));
    if !opened {
        plaintext.fill(0);
    }
    opened
}

unsafe extern "C" fn draw_entropy(ctx: *mut c_void, out: *mut u8, len: usize) -> bool {
    let entropy = unsafe { &mut *(ctx as *mut Box<dyn FnMut(&mut [u8])>) };
    let bytes = unsafe { std::slice::from_raw_parts_mut(out, len) };
    entropy(bytes);
    true
}

unsafe fn bytes_or_empty<'a>(bytes: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(bytes, len) }
    }
}

fn replace_rx_buffer(
    can_replace: bool,
    bytes: usize,
    replace: impl FnOnce(&mut [u8]) -> bool,
) -> Option<Vec<u8>> {
    if !can_replace {
        return None;
    }
    let mut replacement = vec![0u8; bytes];
    replace(&mut replacement).then_some(replacement)
}

fn encode_stale_reply(encode: impl FnOnce(*mut u8, usize) -> i32) -> Option<Vec<u8>> {
    let mut encoded = [0u8; 4];
    let written = encode(encoded.as_mut_ptr(), encoded.len());
    let written = usize::try_from(written).ok()?;
    (written == encoded.len()).then(|| encoded.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RefusingAead;

    impl AeadProvider for RefusingAead {
        fn seal(
            &mut self,
            _key: &[u8; 32],
            _nonce: &[u8; 12],
            _aad: &[u8],
            _plaintext: &[u8],
            _ciphertext: &mut [u8],
            _tag: &mut [u8; 16],
        ) -> bool {
            false
        }

        fn open(
            &mut self,
            _key: &[u8; 32],
            _nonce: &[u8; 12],
            _aad: &[u8],
            _ciphertext: &[u8],
            _tag: &[u8; 16],
            _plaintext: &mut [u8],
        ) -> bool {
            false
        }
    }

    fn test_service(mut byte: u8) -> ClipService {
        ClipService::new(
            Box::new(RefusingAead),
            move |out| {
                for value in out {
                    *value = byte;
                    byte = byte.wrapping_add(13);
                }
            },
            64 * 1024,
        )
    }

    fn sent_body(outputs: Vec<ClipOutput>, expected: u8) -> Vec<u8> {
        let mut found = Vec::new();
        for output in outputs {
            if let ClipOutput::Send { kind, body } = output {
                assert_eq!(kind, expected);
                found = body;
            }
        }
        assert!(!found.is_empty());
        found
    }

    fn make_live(a: &mut ClipService, b: &mut ClipService) {
        let offer = sent_body(a.local_copy(ClipKind::Text, b"activate"), DH_MSG_SEAL_OFFER);
        let accept = sent_body(b.received(DH_MSG_SEAL_OFFER, &offer), DH_MSG_SEAL_ACCEPT);
        let outputs = a.received(DH_MSG_SEAL_ACCEPT, &accept);
        assert!(outputs.iter().any(|output| {
            matches!(output, ClipOutput::Note(note) if note.contains("seal is live"))
        }));
    }

    fn install_offer(service: &mut ClipService, kind: u8, meta: &[u8], total: u64) -> u32 {
        let offer = DhClipOffer {
            id: 17,
            kind,
            total,
            meta: meta.as_ptr(),
            meta_len: meta.len() as u16,
        };
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_handle_offer(
                service.xfer_ptr(),
                &offer,
                actions.as_mut_ptr(),
                actions.len(),
            )
        };
        assert!(count > 0);
        offer.id
    }

    #[test]
    fn internal_transfer_guards_report_each_impossible_state_without_panicking() {
        let mut service = test_service(1);
        assert_eq!(service.progress_line(), "nothing in flight");
        assert!(service.start_pending_if_sealed().is_empty());
        assert_eq!(
            service.sealed_offer(),
            vec![ClipOutput::Note(
                "an offer was asked for with no transfer in flight".to_owned()
            )]
        );
        assert_eq!(
            service.sealed_chunk(9),
            vec![ClipOutput::Note(
                "chunk 9 was asked for and there is no such chunk".to_owned()
            )]
        );
        assert!(service.reoffer().is_empty());
        assert_eq!(
            service.stale_reply(DH_MSG_CLIP_OFFER, &[]),
            vec![ClipOutput::Note(
                "a sealed message would not decode".to_owned()
            )]
        );

        let unknown = DhXferAction {
            kind: 250,
            ..DhXferAction::default()
        };
        assert_eq!(
            service.render(&[unknown]),
            vec![ClipOutput::Note(
                "the transfer core produced action 250, which this helper does not carry"
                    .to_owned()
            )]
        );
        assert_eq!(clip_kind(ClipKind::Files as u8), ClipKind::Files);
        assert_eq!(fail_reason(2), "the payload could not be produced");
        assert_eq!(fail_reason(250), "an unrecorded reason");
        assert!(std::panic::catch_unwind(|| clip_kind(250)).is_err());
        let mut aead = RefusingAead;
        assert!(!aead.open(&[0; 32], &[0; 12], &[], &[], &[0; 16], &mut []));
    }

    #[test]
    fn progress_covers_queued_streaming_and_both_directions() {
        let mut service = test_service(1);
        service.tx_payload = vec![1, 2, 3];
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_offer(
                service.xfer_ptr(),
                ClipKind::Text as u8,
                std::ptr::null(),
                0,
                service.tx_payload.as_ptr(),
                service.tx_payload.len() as u64,
                actions.as_mut_ptr(),
                actions.len(),
            )
        };
        assert_eq!(count, 1);
        assert!(
            service
                .progress_line()
                .contains("sending 0/1 chunks, never requested")
        );

        let mut start = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        assert_eq!(
            unsafe {
                core::dh_xfer_handle_request(
                    service.xfer_ptr(),
                    actions[0].id,
                    start.as_mut_ptr(),
                    start.len(),
                )
            },
            0
        );
        assert!(
            service
                .progress_line()
                .starts_with("sending 0/1 chunks, produced")
        );

        let file_meta = b"bad";
        install_offer(&mut service, ClipKind::Files as u8, file_meta, 1);
        assert!(service.progress_line().contains("receiving 0/1 chunks"));
    }

    #[test]
    fn tick_resumes_a_pending_copy_when_the_seal_became_live() {
        let mut a = test_service(1);
        let mut b = test_service(2);
        make_live(&mut a, &mut b);
        a.have_pending = true;
        a.pending = vec![7, 8, 9];
        a.pending_kind = ClipKind::Text;

        let outputs = a.tick(0, None);

        assert!(outputs.iter().any(|output| {
            matches!(output, ClipOutput::Note(note) if note.contains("could not be sealed"))
        }));
        assert!(!a.have_pending);
    }

    #[test]
    fn lazy_payload_guards_abort_when_no_payload_or_transfer_exists() {
        let mut without_provider = test_service(1);
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        let count = unsafe {
            core::dh_xfer_offer(
                without_provider.xfer_ptr(),
                ClipKind::Files as u8,
                std::ptr::null(),
                0,
                std::ptr::null(),
                3,
                actions.as_mut_ptr(),
                actions.len(),
            )
        };
        assert_eq!(count, 1);
        let mut needed = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        assert_eq!(
            unsafe {
                core::dh_xfer_handle_request(
                    without_provider.xfer_ptr(),
                    actions[0].id,
                    needed.as_mut_ptr(),
                    needed.len(),
                )
            },
            1
        );
        let outputs = without_provider.provide_lazy_payload();
        assert!(outputs.iter().any(|output| {
            matches!(output, ClipOutput::Note(note) if note.contains("promised none"))
        }));
        assert!(outputs.iter().any(|output| {
            matches!(output, ClipOutput::Send { kind, .. } if *kind == DH_MSG_CLIP_CANCEL)
        }));

        let mut without_transfer = test_service(2);
        without_transfer.outgoing_provider = Some(Box::new(|bytes| {
            bytes.push(1);
            true
        }));
        let outputs = without_transfer.provide_lazy_payload();
        assert!(outputs.iter().any(|output| {
            matches!(
                output,
                ClipOutput::Note(note)
                    if note.contains("1 bytes and 0 were offered")
            )
        }));
    }

    #[test]
    fn invalid_delivered_file_metadata_is_never_published() {
        let mut malformed = test_service(1);
        let bad = b"not-a-list";
        install_offer(&mut malformed, ClipKind::Files as u8, bad, 0);
        assert_eq!(
            malformed.deliver_files(0),
            vec![ClipOutput::Note(
                "a file payload arrived with no list to split it by; nothing was written"
                    .to_owned()
            )]
        );

        let mut mismatched = test_service(2);
        let valid = br#"[{"name":"one.bin","size":3}]"#;
        install_offer(&mut mismatched, ClipKind::Files as u8, valid, 3);
        assert_eq!(
            mismatched.deliver_files(4),
            vec![ClipOutput::Note(
                "a file payload of 4 bytes did not match the 3 its list named; nothing was written"
                    .to_owned()
            )]
        );
    }

    #[test]
    fn decoded_file_lists_reject_a_null_name_pointer() {
        let mut decoded = DhFileList {
            count: 1,
            ..DhFileList::default()
        };
        decoded.entries[0].name = std::ptr::null();
        assert!(owned_file_list(&decoded).is_none());
    }

    #[test]
    fn reoffer_requires_a_live_transfer_and_payload() {
        let mut service = test_service(1);
        let payload = [1u8, 2, 3];
        let mut actions = [DhXferAction::default(); DH_XFER_BATCH_MAX + 2];
        assert_eq!(
            unsafe {
                core::dh_xfer_offer(
                    service.xfer_ptr(),
                    ClipKind::Files as u8,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    payload.len() as u64,
                    actions.as_mut_ptr(),
                    actions.len(),
                )
            },
            1
        );

        assert!(service.reoffer().is_empty());
    }

    #[test]
    fn impossible_ffi_failures_are_reported_without_weakening_safety() {
        assert_eq!(replace_rx_buffer(false, 4, |_| true), None);
        assert_eq!(replace_rx_buffer(true, 4, |_| false), None);
        assert_eq!(
            replace_rx_buffer(true, 4, |replacement| {
                replacement[0] = 7;
                true
            }),
            Some(vec![7, 0, 0, 0])
        );

        assert_eq!(encode_stale_reply(|_, _| -1), None);
        assert_eq!(encode_stale_reply(|_, _| 5), None);
        assert_eq!(
            encode_stale_reply(|out, cap| {
                assert_eq!(cap, 4);
                unsafe {
                    std::slice::from_raw_parts_mut(out, cap)
                        .copy_from_slice(&0x1122_3344u32.to_le_bytes());
                }
                4
            }),
            Some(0x1122_3344u32.to_le_bytes().to_vec())
        );
    }

    #[test]
    fn an_impossible_live_stale_reply_encode_failure_does_not_panic() {
        let mut service = test_service(1);
        let offer = sent_body(
            service.local_copy(ClipKind::Text, b"activate"),
            DH_MSG_SEAL_OFFER,
        );

        assert_eq!(
            service.stale_reply_with(DH_MSG_CLIP_OFFER, &offer, |_, _, _| -1),
            vec![ClipOutput::Note("a SEAL_STALE would not encode".to_owned())]
        );
    }
}
