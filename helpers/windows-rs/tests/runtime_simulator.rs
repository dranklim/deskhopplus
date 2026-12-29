// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use deskhop_helper::clip::{AeadProvider, ClipOutput, ClipService, FileEntry};
use deskhop_helper::clipboard_host::{ClipboardHost, NativeClipboard};
use deskhop_helper::clipboard_logic::ClipboardCopy;
use deskhop_helper::config_api::ApiRequest;
use deskhop_helper::core::{
    DH_CFG_IMAGE_KIND_BEGIN, DH_MSG_ARRIVAL, DH_MSG_CFG_GET, DH_MSG_CFG_IMAGE,
    DH_MSG_CFG_IMAGE_ACK, DH_MSG_CFG_VALUE, DH_MSG_CLIP_CANCEL, DH_MSG_CLIP_OFFER,
    DH_MSG_CLIP_REQUEST, DH_MSG_PLACE, DH_MSG_PLACE_REFUSED, DH_MSG_POS_QUERY, DH_MSG_POS_RESPONSE,
    DH_MSG_SEAL_ACCEPT, DH_MSG_SEAL_OFFER,
};
use deskhop_helper::core::{DH_REPORT_FRAME_CONTINUES, DH_REPORT_FRAME_START};
use deskhop_helper::cursor::{CursorPlacement, CursorPlatform};
use deskhop_helper::fw_image::{
    FW_IMAGE_BASE, FW_IMAGE_PAGE, FW_IMAGE_PAGES, FW_IMAGE_SIZE, FW_UF2_FAMILY_RP2040,
};
use deskhop_helper::hid_transport::{
    HidBackend, HidChannel, HidInterface, HidTransport, channel_product_id, channel_usage,
    channel_usage_page, channel_vendor_id,
};
use deskhop_helper::runtime::{HelperRuntime, RuntimeParts, RuntimePlatform};
use deskhop_helper::session::SessionState;
use deskhop_helper::simulator::{FakeBoard, FakeWindows};

struct NoopAead;

impl AeadProvider for NoopAead {
    fn seal(
        &mut self,
        _key: &[u8; 32],
        _nonce: &[u8; 12],
        _aad: &[u8],
        plaintext: &[u8],
        ciphertext: &mut [u8],
        tag: &mut [u8; 16],
    ) -> bool {
        let plain = plaintext.as_ptr() as usize;
        let cipher = ciphertext.as_ptr() as usize;
        assert!(
            plain.saturating_add(plaintext.len()) <= cipher
                || cipher.saturating_add(ciphertext.len()) <= plain
        );
        ciphertext[..plaintext.len()].copy_from_slice(plaintext);
        tag.fill(1);
        true
    }

    fn open(
        &mut self,
        _key: &[u8; 32],
        _nonce: &[u8; 12],
        _aad: &[u8],
        ciphertext: &[u8],
        _tag: &[u8; 16],
        plaintext: &mut [u8],
    ) -> bool {
        plaintext[..ciphertext.len()].copy_from_slice(ciphertext);
        true
    }
}

struct FakeCursor {
    secure: Rc<Cell<bool>>,
}

impl FakeCursor {
    fn new(secure: Rc<Cell<bool>>) -> Self {
        Self { secure }
    }
}

impl Default for FakeCursor {
    fn default() -> Self {
        Self::new(Rc::new(Cell::new(false)))
    }
}

impl CursorPlatform for FakeCursor {
    fn secure_desktop_active(&mut self) -> bool {
        self.secure.get()
    }

    fn foreground_is_higher_integrity(&mut self, _detail: &mut String) -> bool {
        false
    }

    fn set_cursor_and_verify(&mut self, _x: i32, _y: i32, _failure_detail: &mut String) -> bool {
        true
    }

    fn display_snapshot(
        &mut self,
        rects: &mut Vec<deskhop_helper::core::DhDisplayRect>,
        primary_index: &mut usize,
    ) -> bool {
        rects.clear();
        rects.push(deskhop_helper::core::DhDisplayRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        });
        *primary_index = 0;
        true
    }

    fn cursor_position(&mut self) -> Option<(i32, i32)> {
        Some((0, 0))
    }
}

struct FakeClipboard {
    sequence: u32,
    owner: usize,
    writes: Vec<String>,
    snapshot: Option<ClipboardCopy>,
}

impl NativeClipboard for FakeClipboard {
    fn sequence_number(&mut self) -> u32 {
        self.sequence
    }

    fn owner_token(&mut self) -> usize {
        self.owner
    }

    fn read_snapshot(
        &mut self,
        _want_files: bool,
    ) -> deskhop_helper::clipboard_logic::ClipboardCopy {
        self.snapshot.take().unwrap_or_default()
    }

    fn write_text(&mut self, utf8: &[u8]) -> bool {
        self.writes
            .push(format!("text:{}", String::from_utf8_lossy(utf8)));
        self.sequence = self.sequence.wrapping_add(1);
        true
    }

    fn write_image(&mut self, _png: &[u8], _expected_sequence: Option<u32>) -> bool {
        self.writes.push("image".to_owned());
        self.sequence = self.sequence.wrapping_add(1);
        true
    }

    fn write_bundle(&mut self, _utf8: &[u8], _png: &[u8]) -> bool {
        self.writes.push("bundle".to_owned());
        self.sequence = self.sequence.wrapping_add(1);
        true
    }

    fn write_files(&mut self, paths: &[PathBuf]) -> bool {
        self.writes.push(format!("files:{}", paths.len()));
        self.sequence = self.sequence.wrapping_add(1);
        true
    }
}

#[derive(Default)]
struct Recorder {
    states: Vec<u8>,
    logs: Vec<String>,
    offers: Vec<u32>,
    firmware_progress: Vec<(u32, u32)>,
    firmware_notes: Vec<(String, bool)>,
}

impl RuntimePlatform for Recorder {
    fn store_board_key(&mut self, _key: &[u8]) -> bool {
        true
    }

    fn show_state(&mut self, state: u8) {
        self.states.push(state);
    }

    fn ask_about_files(&mut self, offer: &deskhop_helper::clip::FileOffer) {
        self.offers.push(offer.id);
    }

    fn withdraw_file_question(&mut self, _id: u32) {}

    fn tell_user(&mut self, _message: &str) {}

    fn tell_news(&mut self, _message: &str) {}

    fn show_peer(&mut self, _connected: bool) {}

    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }

    fn show_firmware(&mut self, sent: u32, total: u32) {
        self.firmware_progress.push((sent, total));
    }

    fn note_firmware(&mut self, message: &str, warning: bool) {
        self.firmware_notes.push((message.to_owned(), warning));
    }
}

struct BoardState {
    board: FakeBoard,
    responses: VecDeque<Vec<u8>>,
    sent_kinds: Vec<u8>,
    sent_frames: Vec<Vec<u8>>,
    interfaces: Vec<HidInterface>,
    fail_write: Option<String>,
}

impl BoardState {
    fn enqueue_board_frame(&mut self, kind: u8, body: &[u8], now_ms: u32) {
        self.responses.extend(
            self.board
                .emit_frame(kind, body, now_ms)
                .into_iter()
                .map(Vec::from),
        );
    }
}

struct SimulatedBackend {
    state: Arc<Mutex<BoardState>>,
}

struct SimulatedChannel {
    state: Arc<Mutex<BoardState>>,
    stream: Vec<u8>,
}

impl SimulatedBackend {
    fn new(board: FakeBoard) -> (Self, Arc<Mutex<BoardState>>) {
        let interfaces = (0..2)
            .map(|index| HidInterface {
                path: format!("simulated-normal-{index}"),
                serial: "simulated-board".to_owned(),
                vendor_id: channel_vendor_id(),
                product_id: channel_product_id(),
                usage_page: channel_usage_page(),
                usage: channel_usage() + index,
                input_report_bytes: 65,
                output_report_bytes: 65,
            })
            .collect();
        let state = Arc::new(Mutex::new(BoardState {
            board,
            responses: VecDeque::new(),
            sent_kinds: Vec::new(),
            sent_frames: Vec::new(),
            interfaces,
            fail_write: None,
        }));
        (
            Self {
                state: Arc::clone(&state),
            },
            state,
        )
    }
}

impl HidBackend for SimulatedBackend {
    fn enumerate(&mut self) -> Result<Vec<HidInterface>, String> {
        Ok(self.state.lock().unwrap().interfaces.clone())
    }

    fn open(&mut self, _interface: &HidInterface) -> Result<Box<dyn HidChannel>, String> {
        Ok(Box::new(SimulatedChannel {
            state: Arc::clone(&self.state),
            stream: Vec::new(),
        }))
    }
}

impl HidChannel for SimulatedChannel {
    fn poll_report(&mut self, _timeout_ms: u32) -> Result<Option<Vec<u8>>, String> {
        Ok(self.state.lock().unwrap().responses.pop_front())
    }

    fn write_report(&mut self, report: &[u8], _timeout_ms: u32) -> Result<(), String> {
        if let Some(error) = self.state.lock().unwrap().fail_write.clone() {
            return Err(error);
        }
        if report.len() != 64 {
            return Err(format!("expected a 64-byte report, got {}", report.len()));
        }
        if report[0] == DH_REPORT_FRAME_START {
            self.stream.clear();
        } else if report[0] != DH_REPORT_FRAME_CONTINUES {
            return Err("unknown report framing byte".to_owned());
        }
        self.stream.extend_from_slice(&report[1..]);
        if self.stream.len() < 4 {
            return Ok(());
        }
        let payload_len = u16::from_le_bytes([self.stream[2], self.stream[3]]) as usize;
        let total = 4 + payload_len;
        if self.stream.len() < total {
            return Ok(());
        }
        let frame = self.stream[..total].to_vec();
        {
            let mut state = self.state.lock().unwrap();
            state.sent_kinds.push(frame[0]);
            state.sent_frames.push(frame.clone());
        }
        let reports = self.state.lock().unwrap().board.receive_frame(&frame, 0);
        let mut state = self.state.lock().unwrap();
        for report in reports {
            state.responses.push_back(report.to_vec());
        }
        Ok(())
    }
}

fn connected_runtime(
    clipboard: FakeClipboard,
) -> (
    HelperRuntime<FakeClipboard, Recorder>,
    Arc<Mutex<BoardState>>,
) {
    connected_runtime_with_cursor(clipboard, FakeCursor::default())
}

fn connected_runtime_with_cursor(
    clipboard: FakeClipboard,
    cursor: FakeCursor,
) -> (
    HelperRuntime<FakeClipboard, Recorder>,
    Arc<Mutex<BoardState>>,
) {
    connected_runtime_with_cursor_and_root(
        clipboard,
        cursor,
        std::env::temp_dir().join("deskhopplus-runtime-simulator"),
    )
}

fn connected_runtime_with_cursor_and_root(
    clipboard: FakeClipboard,
    cursor: FakeCursor,
    file_root: PathBuf,
) -> (
    HelperRuntime<FakeClipboard, Recorder>,
    Arc<Mutex<BoardState>>,
) {
    let mut windows = FakeWindows::default();
    let helper = windows.paired_session();
    let board = FakeBoard::registered(&windows, [0x33; 32]);
    let (backend, state) = SimulatedBackend::new(board);

    let transport = HidTransport::new(Box::new(backend));
    let clipboard_service = ClipService::new(
        Box::new(NoopAead),
        |bytes| {
            for (index, byte) in bytes.iter_mut().enumerate() {
                *byte = index as u8;
            }
        },
        ClipService::DEFAULT_CAPACITY,
    );
    let cursor = CursorPlacement::new(Box::new(cursor));
    let mut runtime = HelperRuntime::new(
        RuntimeParts {
            session: helper,
            transport,
            clipboard_service,
            cursor,
            clipboard: ClipboardHost::new(clipboard),
            platform: Recorder::default(),
            now_ms: 0,
        },
        file_root,
    );

    runtime.start();
    for now in (0..1_000).step_by(250) {
        runtime.set_now(now);
        runtime.pump_hid();
        runtime.tick(now);
        if runtime.session().state() == SessionState::Connected {
            break;
        }
    }

    assert_eq!(runtime.session().state(), SessionState::Connected);
    (runtime, state)
}

fn external_copy(sequence: u32, copy: impl FnOnce(&mut ClipboardCopy)) -> FakeClipboard {
    let mut snapshot = ClipboardCopy {
        sequence,
        owner: 17,
        ..ClipboardCopy::default()
    };
    copy(&mut snapshot);
    FakeClipboard {
        sequence: sequence - 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: Some(snapshot),
    }
}

fn authenticated_body(frame: &[u8]) -> &[u8] {
    let length = u16::from_le_bytes([frame[2], frame[3]]) as usize;
    &frame[28..4 + length]
}

fn settle_runtime_and_remote(
    runtime: &mut HelperRuntime<FakeClipboard, Recorder>,
    state: &Arc<Mutex<BoardState>>,
    remote: &mut ClipService,
    initial: Vec<ClipOutput>,
    consumed_frames: &mut usize,
) {
    let mut remote_outputs: VecDeque<ClipOutput> = initial.into();
    let mut rounds = 0usize;
    loop {
        rounds += 1;
        assert!(rounds < 10_000, "runtime and remote helper did not settle");

        let mut queued_board_frame = false;
        while let Some(output) = remote_outputs.pop_front() {
            match output {
                ClipOutput::Send { kind, body } => {
                    state.lock().unwrap().enqueue_board_frame(kind, &body, 1);
                    queued_board_frame = true;
                }
                ClipOutput::ProtocolError(detail) => {
                    panic!("remote helper reported a protocol error: {detail}");
                }
                _ => {}
            }
        }

        runtime.pump_hid();
        let frames = {
            let state = state.lock().unwrap();
            let frames = state.sent_frames[*consumed_frames..].to_vec();
            *consumed_frames = state.sent_frames.len();
            frames
        };
        for frame in frames {
            remote_outputs.extend(remote.received(frame[0], authenticated_body(&frame)));
        }

        let pending_board_reports = !state.lock().unwrap().responses.is_empty();
        if remote_outputs.is_empty() && !queued_board_frame && !pending_board_reports {
            break;
        }
    }
}

fn whole_uf2(version: u16) -> Vec<u8> {
    fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    let mut file = vec![0; FW_IMAGE_PAGES as usize * 512];
    for page in 0..FW_IMAGE_PAGES {
        let at = page as usize * 512;
        put_u32(&mut file, at, 0x0A32_4655);
        put_u32(&mut file, at + 4, 0x9E5D_5157);
        put_u32(&mut file, at + 8, 0x0000_2000);
        put_u32(&mut file, at + 12, FW_IMAGE_BASE + page * FW_IMAGE_PAGE);
        put_u32(&mut file, at + 16, FW_IMAGE_PAGE);
        put_u32(&mut file, at + 20, page);
        put_u32(&mut file, at + 24, FW_IMAGE_PAGES);
        put_u32(&mut file, at + 28, FW_UF2_FAMILY_RP2040);
        put_u32(&mut file, at + 508, 0x0AB1_6F30);
    }

    let metadata_page = (FW_IMAGE_SIZE - 4096) / FW_IMAGE_PAGE;
    let payload = metadata_page as usize * 512 + 32;
    file[payload] = 0x0d;
    file[payload + 1] = 0xf0;
    file[payload + 4..payload + 6].copy_from_slice(&version.to_le_bytes());
    file
}

#[test]
fn runtime_reaches_connected_through_real_shared_c_session_and_hid_reports() {
    let (runtime, _) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });

    assert_eq!(runtime.session().state(), SessionState::Connected);
    assert!(
        runtime
            .platform()
            .states
            .contains(&deskhop_helper::words::HELPER_CONNECTED)
    );
    assert!(runtime.clipboard_service().may_send());
    assert!(runtime.clipboard_service().may_receive());
}

#[test]
fn runtime_offers_local_text_through_the_real_hid_session() {
    let clipboard = external_copy(2, |copy| {
        copy.has_text = true;
        copy.text = b"cross through the runtime".to_vec();
    });
    let (mut runtime, state) = connected_runtime(clipboard);
    runtime.clipboard_mut().clipboard_mut().sequence = 2;
    runtime.clipboard_mut().clipboard_mut().owner = 17;
    let before = state.lock().unwrap().sent_kinds.len();

    runtime.poll_clipboard();

    let sent = &state.lock().unwrap().sent_kinds[before..];
    assert_eq!(sent.first(), Some(&DH_MSG_SEAL_OFFER));
    assert!(
        !sent.contains(&DH_MSG_CLIP_OFFER),
        "the clipboard offer must wait for a live seal: {sent:?}"
    );
}

#[test]
fn runtime_never_reads_copied_files_before_the_peer_accepts() {
    let reads = Rc::new(Cell::new(0));
    let provider_reads = Rc::clone(&reads);
    let clipboard = external_copy(2, move |copy| {
        copy.has_text = false;
        copy.files = vec![deskhop_helper::clip::FileEntry {
            name: "report.bin".to_owned(),
            size: 4,
        }];
        copy.read_files = Some(Box::new(move |payload| {
            provider_reads.set(provider_reads.get() + 1);
            payload.extend_from_slice(b"data");
            true
        }));
    });
    let (mut runtime, state) = connected_runtime(clipboard);
    runtime.clipboard_mut().clipboard_mut().sequence = 2;
    runtime.clipboard_mut().clipboard_mut().owner = 17;
    let before = state.lock().unwrap().sent_kinds.len();

    runtime.poll_clipboard();
    runtime.set_now(500);
    runtime.tick(500);
    runtime.set_now(2_500);
    runtime.tick(2_500);

    assert_eq!(reads.get(), 0);
    let sent = &state.lock().unwrap().sent_kinds[before..];
    assert!(sent.contains(&DH_MSG_SEAL_OFFER));
    assert!(
        !sent.contains(&DH_MSG_CLIP_OFFER),
        "the file names and bytes must not be offered without a seal: {sent:?}"
    );
}

#[test]
fn runtime_abort_send_cancels_a_live_file_transfer_without_ending_the_session() {
    let reads = Arc::new(AtomicUsize::new(0));
    let provider_reads = Arc::clone(&reads);
    let clipboard = external_copy(2, move |copy| {
        copy.files = vec![deskhop_helper::clip::FileEntry {
            name: "large.bin".to_owned(),
            size: 2 * 1024 * 1024,
        }];
        copy.read_files = Some(Box::new(move |payload| {
            provider_reads.fetch_add(1, Ordering::SeqCst);
            payload.resize(2 * 1024 * 1024, 0x5A);
            true
        }));
    });
    let (mut runtime, state) = connected_runtime(clipboard);
    runtime.clipboard_mut().clipboard_mut().sequence = 2;
    runtime.clipboard_mut().clipboard_mut().owner = 17;
    let before = state.lock().unwrap().sent_frames.len();

    runtime.poll_clipboard();
    let seal_offer = state
        .lock()
        .unwrap()
        .sent_frames
        .get(before)
        .expect("the copied files must first offer a seal")
        .clone();
    assert_eq!(seal_offer[0], DH_MSG_SEAL_OFFER);

    let mut remote = ClipService::new(
        Box::new(NoopAead),
        |bytes| bytes.fill(3),
        ClipService::DEFAULT_CAPACITY,
    );
    let outputs = remote.received(DH_MSG_SEAL_OFFER, authenticated_body(&seal_offer));
    for output in outputs {
        if let deskhop_helper::clip::ClipOutput::Send { kind, body } = output {
            assert_eq!(kind, DH_MSG_SEAL_ACCEPT);
            state.lock().unwrap().enqueue_board_frame(kind, &body, 2);
        }
    }
    runtime.pump_hid();

    let offer = state
        .lock()
        .unwrap()
        .sent_frames
        .iter()
        .skip(before)
        .find(|frame| frame[0] == DH_MSG_CLIP_OFFER)
        .cloned()
        .expect("the live seal must release the file offer");
    let id = u32::from_le_bytes(authenticated_body(&offer)[..4].try_into().unwrap());
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_CLIP_REQUEST, &id.to_le_bytes(), 3);
    runtime.pump_hid();
    assert!(runtime.clipboard_service().awaiting_send());

    runtime.abort_send();

    assert!(!runtime.clipboard_service().awaiting_send());
    assert_eq!(runtime.session().state(), SessionState::Connected);
    assert_eq!(
        reads.load(Ordering::SeqCst),
        1,
        "the provider is read only after the other helper accepts the offer"
    );
    assert!(
        runtime.clipboard().clipboard().writes.is_empty(),
        "cancelling must not deliver a partial file set"
    );
    assert!(
        state
            .lock()
            .unwrap()
            .sent_frames
            .iter()
            .skip(before)
            .any(|frame| frame[0] == DH_MSG_CLIP_CANCEL),
        "cancelling must withdraw the offer before any file bytes are read"
    );
    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("transfer leaving this computer was cancelled"))
    );
}

#[test]
fn runtime_abort_receive_withdraws_an_accepted_file_set_before_any_bytes_arrive() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    let before = state.lock().unwrap().sent_frames.len();
    let reads = Arc::new(AtomicUsize::new(0));
    let provider_reads = Arc::clone(&reads);
    let mut remote = ClipService::new(
        Box::new(NoopAead),
        |bytes| bytes.fill(4),
        ClipService::DEFAULT_CAPACITY,
    );
    let outputs = remote.local_copy_files(
        vec![deskhop_helper::clip::FileEntry {
            name: "large.bin".to_owned(),
            size: 2 * 1024 * 1024,
        }],
        move |payload| {
            provider_reads.fetch_add(1, Ordering::SeqCst);
            payload.resize(2 * 1024 * 1024, 0x6B);
            true
        },
    );
    let seal_offer = outputs
        .into_iter()
        .find_map(|output| match output {
            deskhop_helper::clip::ClipOutput::Send {
                kind: DH_MSG_SEAL_OFFER,
                body,
            } => Some(body),
            _ => None,
        })
        .expect("a file copy must first offer a seal");
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_SEAL_OFFER, &seal_offer, 2);
    runtime.pump_hid();

    let seal_accept = state
        .lock()
        .unwrap()
        .sent_frames
        .iter()
        .skip(before)
        .find(|frame| frame[0] == DH_MSG_SEAL_ACCEPT)
        .cloned()
        .expect("the receiving helper must answer the seal offer");
    let outputs = remote.received(DH_MSG_SEAL_ACCEPT, authenticated_body(&seal_accept));
    let offer = outputs
        .into_iter()
        .find_map(|output| match output {
            deskhop_helper::clip::ClipOutput::Send {
                kind: DH_MSG_CLIP_OFFER,
                body,
            } => Some(body),
            _ => None,
        })
        .expect("accepting the seal must release the file offer");
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_CLIP_OFFER, &offer, 3);
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_ARRIVAL, &[0], 3);
    runtime.pump_hid();

    let id = runtime
        .clipboard_service()
        .awaiting_decision()
        .expect("arrival must put the file question on the tray")
        .id;
    runtime.accept_files(id);
    runtime.abort_receive();

    assert!(runtime.clipboard_service().arriving().is_none());
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert!(runtime.clipboard().clipboard().writes.is_empty());
    assert!(
        state
            .lock()
            .unwrap()
            .sent_frames
            .iter()
            .skip(before)
            .any(|frame| frame[0] == DH_MSG_CLIP_CANCEL),
        "the accepted receive must send a cancellation"
    );
}

#[test]
fn runtime_decline_file_offer_reads_nothing_and_publishes_nothing() {
    let root = std::env::temp_dir().join(format!(
        "deskhopplus-runtime-declined-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let (mut runtime, state) = connected_runtime_with_cursor_and_root(
        FakeClipboard {
            sequence: 1,
            owner: 0,
            writes: Vec::new(),
            snapshot: None,
        },
        FakeCursor::default(),
        root.clone(),
    );
    let mut consumed_frames = state.lock().unwrap().sent_frames.len();
    let reads = Arc::new(AtomicUsize::new(0));
    let provider_reads = Arc::clone(&reads);
    let mut remote = ClipService::new(
        Box::new(NoopAead),
        |bytes| bytes.fill(5),
        ClipService::DEFAULT_CAPACITY,
    );
    let initial = remote.local_copy_files(
        vec![FileEntry {
            name: "never-read.bin".to_owned(),
            size: 2 * 1024 * 1024,
        }],
        move |payload| {
            provider_reads.fetch_add(1, Ordering::SeqCst);
            payload.resize(2 * 1024 * 1024, 0x5A);
            true
        },
    );
    settle_runtime_and_remote(
        &mut runtime,
        &state,
        &mut remote,
        initial,
        &mut consumed_frames,
    );
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_ARRIVAL, &[0], 2);
    runtime.pump_hid();

    let id = runtime
        .clipboard_service()
        .awaiting_decision()
        .expect("the file question must be shown after arrival")
        .id;
    runtime.decline_files(id);

    assert!(runtime.clipboard_service().awaiting_decision().is_none());
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert!(!root.exists());
    assert!(runtime.clipboard().clipboard().writes.is_empty());
    assert!(
        state
            .lock()
            .unwrap()
            .sent_frames
            .iter()
            .skip(consumed_frames)
            .any(|frame| frame[0] == DH_MSG_CLIP_CANCEL),
        "declining must tell the copy side that the transfer was cancelled"
    );
}

#[test]
fn runtime_receives_a_file_set_through_its_atomic_store_and_clipboard() {
    let root =
        std::env::temp_dir().join(format!("deskhopplus-runtime-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (mut runtime, state) = connected_runtime_with_cursor_and_root(
        FakeClipboard {
            sequence: 1,
            owner: 0,
            writes: Vec::new(),
            snapshot: None,
        },
        FakeCursor::default(),
        root.clone(),
    );
    let mut consumed_frames = state.lock().unwrap().sent_frames.len();
    let mut remote_entropy = 0u8;
    let mut remote = ClipService::new(
        Box::new(NoopAead),
        move |bytes| {
            remote_entropy = remote_entropy.wrapping_add(1);
            for (index, byte) in bytes.iter_mut().enumerate() {
                *byte = (index as u8).wrapping_mul(19).wrapping_add(remote_entropy);
            }
        },
        ClipService::DEFAULT_CAPACITY,
    );
    let first = b"first file".to_vec();
    let second = b"second file with boundaries".to_vec();
    let files = vec![
        FileEntry {
            name: "\u{62a5}\u{544a}.txt".to_owned(),
            size: first.len() as u64,
        },
        FileEntry {
            name: "\u{62a5}\u{544a}.txt".to_owned(),
            size: second.len() as u64,
        },
    ];
    let bytes = [first.as_slice(), second.as_slice()].concat();
    let initial = remote.local_copy_files(files, move |payload| {
        payload.extend_from_slice(&bytes);
        true
    });

    settle_runtime_and_remote(
        &mut runtime,
        &state,
        &mut remote,
        initial,
        &mut consumed_frames,
    );

    assert_eq!(
        runtime.clipboard().clipboard().writes,
        vec!["files:2".to_owned()]
    );
    assert_eq!(runtime.session().state(), SessionState::Connected);
    let sets: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(sets.len(), 1);
    assert_eq!(
        std::fs::read(sets[0].join("\u{62a5}\u{544a}.txt")).unwrap(),
        first
    );
    assert_eq!(
        std::fs::read(sets[0].join("\u{62a5}\u{544a}-2.txt")).unwrap(),
        second
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn runtime_carries_a_config_read_and_returns_its_answer() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    let before = state.lock().unwrap().sent_frames.len();
    let cookie = runtime
        .begin_config_request(&ApiRequest {
            method: "POST".to_owned(),
            target: "/api/field?id=207".to_owned(),
            body: String::new(),
        })
        .expect("a live runtime must carry a config read");
    assert_ne!(cookie, 0);
    assert_eq!(
        state
            .lock()
            .unwrap()
            .sent_frames
            .get(before)
            .map(|frame| frame[0]),
        Some(DH_MSG_CFG_GET)
    );

    state.lock().unwrap().enqueue_board_frame(
        DH_MSG_CFG_VALUE,
        &[207, 0, 2, 5, 1, 1, 0, 0, 0, 0],
        1,
    );
    runtime.pump_hid();

    let answers = runtime.take_config_answers();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].0, cookie);
    assert!(answers[0].1.ok);
    assert_eq!(answers[0].1.value[1], 5);
}

#[test]
fn runtime_sends_firmware_pages_only_after_acknowledged_offsets() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    let before = state.lock().unwrap().sent_frames.len();
    runtime
        .start_firmware_update(&whole_uf2(1107))
        .expect("a valid firmware image must start");
    assert_eq!(
        state
            .lock()
            .unwrap()
            .sent_frames
            .get(before)
            .map(|frame| frame[0]),
        Some(DH_MSG_CFG_IMAGE)
    );
    assert_eq!(
        state.lock().unwrap().sent_frames.len(),
        before + 1,
        "only the begin frame may be in flight"
    );

    state.lock().unwrap().enqueue_board_frame(
        DH_MSG_CFG_IMAGE_ACK,
        &[DH_CFG_IMAGE_KIND_BEGIN, 0, 0, 0, 0, 0],
        1,
    );
    runtime.pump_hid();
    assert!(
        runtime.session().can_send_bulk(),
        "the board acknowledgement must not end the session: {:?}",
        runtime.platform().logs
    );

    let state = state.lock().unwrap();
    assert_eq!(
        state.sent_frames.len(),
        before + 2,
        "the first data page follows the begin acknowledgement: {:?}",
        runtime.platform().logs
    );
    assert_eq!(state.sent_frames[before + 1][0], DH_MSG_CFG_IMAGE);
    drop(state);
    assert_eq!(
        runtime.platform().firmware_progress.first(),
        Some(&(0, FW_IMAGE_SIZE))
    );
}

#[test]
fn runtime_answers_cursor_queries_and_refuses_placement_on_the_secure_desktop() {
    let secure = Rc::new(Cell::new(false));
    let (mut runtime, state) = connected_runtime_with_cursor(
        FakeClipboard {
            sequence: 1,
            owner: 0,
            writes: Vec::new(),
            snapshot: None,
        },
        FakeCursor::new(Rc::clone(&secure)),
    );

    let before_query = state.lock().unwrap().sent_frames.len();
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_POS_QUERY, &[7], 1);
    runtime.pump_hid();
    {
        let state = state.lock().unwrap();
        assert_eq!(
            state.sent_frames[before_query][0], DH_MSG_POS_RESPONSE,
            "a cursor query must be answered immediately"
        );
    }

    secure.set(true);
    let before_place = state.lock().unwrap().sent_frames.len();
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_PLACE, &[2, 1, 1, 0, 128], 2);
    runtime.pump_hid();

    let state = state.lock().unwrap();
    assert_eq!(
        state.sent_frames[before_place][0], DH_MSG_PLACE_REFUSED,
        "a secure desktop placement must be refused back to the board"
    );
}

#[test]
fn runtime_ends_the_session_immediately_when_a_hid_write_fails() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    state.lock().unwrap().fail_write = Some("injected HID write failure".to_owned());
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_POS_QUERY, &[7], 1);

    runtime.pump_hid();

    assert!(
        !runtime.session().can_send_bulk(),
        "a failed HID write must end the live session without waiting for liveness expiry: {:?}",
        runtime.platform().logs
    );
    assert!(
        !runtime.transport().holding_channels(),
        "a failed HID write must release every channel without waiting for liveness expiry"
    );
    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("injected HID write failure"))
    );
}

#[test]
fn runtime_releases_channels_on_removal_and_reconnects_without_restart() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    let interfaces = state.lock().unwrap().interfaces.clone();

    state.lock().unwrap().interfaces.clear();
    runtime.set_now(1_000);
    runtime.rescan_hid();
    assert!(!runtime.transport().holding_channels());
    runtime.tick(6_000);
    assert_eq!(runtime.session().state(), SessionState::DeviceAbsent);

    state.lock().unwrap().interfaces = interfaces;
    runtime.set_now(7_000);
    runtime.rescan_hid();
    for now in (7_000..9_000).step_by(250) {
        runtime.set_now(now);
        runtime.pump_hid();
        runtime.tick(now);
        if runtime.session().state() == SessionState::Connected {
            break;
        }
    }

    assert_eq!(runtime.session().state(), SessionState::Connected);
    assert!(runtime.transport().holding_channels());
}
