// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use deskhop_helper::clip::{AeadProvider, ClipOutput, ClipService, FileEntry};
use deskhop_helper::clipboard_host::{ClipboardHost, ClipboardWriteResult, NativeClipboard};
use deskhop_helper::clipboard_logic::ClipboardCopy;
use deskhop_helper::config_api::ApiRequest;
use deskhop_helper::core::{
    DH_CFG_IMAGE_KIND_BEGIN, DH_CFG_IMAGE_KIND_DATA, DH_CFG_IMAGE_KIND_FINISH, DH_MSG_ARRIVAL,
    DH_MSG_CFG_GET, DH_MSG_CFG_IMAGE, DH_MSG_CFG_IMAGE_ACK, DH_MSG_CFG_SAVE, DH_MSG_CFG_SERVICE,
    DH_MSG_CFG_SET, DH_MSG_CFG_TRACE, DH_MSG_CFG_VALUE, DH_MSG_CLIP_CANCEL, DH_MSG_CLIP_CHUNK,
    DH_MSG_CLIP_OFFER, DH_MSG_CLIP_REQUEST, DH_MSG_DEVICE_DROPS, DH_MSG_DEVICE_HEARTBEAT,
    DH_MSG_HOST_SLEEP, DH_MSG_PEER_HELPER, DH_MSG_PLACE, DH_MSG_PLACE_REFUSED, DH_MSG_POS_QUERY,
    DH_MSG_POS_RESPONSE, DH_MSG_SEAL_ACCEPT, DH_MSG_SEAL_OFFER, DhDeviceDrops,
};
use deskhop_helper::core::{DH_REPORT_FRAME_CONTINUES, DH_REPORT_FRAME_START};
use deskhop_helper::cursor::{CursorPlacement, CursorPlatform};
use deskhop_helper::fw_image::{
    FW_IMAGE_BASE, FW_IMAGE_METADATA_OFFSET, FW_IMAGE_PAGE, FW_IMAGE_PAGES, FW_IMAGE_SIZE,
    FW_UF2_FAMILY_RP2040,
};
use deskhop_helper::hid_transport::{
    HidBackend, HidChannel, HidInterface, HidTransport, channel_config_usage, channel_product_id,
    channel_usage, channel_usage_page, channel_vendor_id,
};
use deskhop_helper::output_dispatch::HelperEffects;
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

    fn write_text(&mut self, utf8: &[u8]) -> ClipboardWriteResult {
        self.writes
            .push(format!("text:{}", String::from_utf8_lossy(utf8)));
        self.sequence = self.sequence.wrapping_add(1);
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_image(
        &mut self,
        _png: &[u8],
        _expected_sequence: Option<u32>,
    ) -> ClipboardWriteResult {
        self.writes.push("image".to_owned());
        self.sequence = self.sequence.wrapping_add(1);
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_bundle(&mut self, _utf8: &[u8], _png: &[u8]) -> ClipboardWriteResult {
        self.writes.push("bundle".to_owned());
        self.sequence = self.sequence.wrapping_add(1);
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_files(&mut self, paths: &[PathBuf]) -> ClipboardWriteResult {
        self.writes.push(format!("files:{}", paths.len()));
        self.sequence = self.sequence.wrapping_add(1);
        ClipboardWriteResult::accepted(self.sequence)
    }
}

struct DeferredClipboard {
    sequence: u32,
    owner: usize,
    snapshot: Option<ClipboardCopy>,
    pending: Option<ClipboardCopy>,
    ready: bool,
}

impl NativeClipboard for DeferredClipboard {
    fn sequence_number(&mut self) -> u32 {
        self.sequence
    }

    fn owner_token(&mut self) -> usize {
        self.owner
    }

    fn slow_read_owner(&self) -> String {
        "simulated clipboard owner".to_owned()
    }

    fn read_snapshot(&mut self, _want_files: bool) -> ClipboardCopy {
        ClipboardCopy::default()
    }

    fn begin_read(&mut self, _want_files: bool) -> Option<ClipboardCopy> {
        self.pending = self.snapshot.take();
        None
    }

    fn take_read(&mut self) -> Option<ClipboardCopy> {
        self.ready.then(|| self.pending.take()).flatten()
    }

    fn write_text(&mut self, _utf8: &[u8]) -> ClipboardWriteResult {
        ClipboardWriteResult::rejected()
    }

    fn write_image(
        &mut self,
        _png: &[u8],
        _expected_sequence: Option<u32>,
    ) -> ClipboardWriteResult {
        ClipboardWriteResult::rejected()
    }

    fn write_bundle(&mut self, _utf8: &[u8], _png: &[u8]) -> ClipboardWriteResult {
        ClipboardWriteResult::rejected()
    }

    fn write_files(&mut self, _paths: &[PathBuf]) -> ClipboardWriteResult {
        ClipboardWriteResult::rejected()
    }
}

enum ScriptedRead {
    Slow,
    Ready {
        copy: ClipboardCopy,
        next_sequence: u32,
    },
}

struct ScriptedClipboard {
    sequence: u32,
    owner: usize,
    reads: VecDeque<ScriptedRead>,
    take: Option<ClipboardCopy>,
}

impl NativeClipboard for ScriptedClipboard {
    fn sequence_number(&mut self) -> u32 {
        self.sequence
    }

    fn owner_token(&mut self) -> usize {
        self.owner
    }

    fn slow_read_owner(&self) -> String {
        "queued clipboard owner".to_owned()
    }

    fn read_snapshot(&mut self, _want_files: bool) -> ClipboardCopy {
        ClipboardCopy::default()
    }

    fn begin_read(&mut self, _want_files: bool) -> Option<ClipboardCopy> {
        match self.reads.pop_front() {
            Some(ScriptedRead::Ready {
                copy,
                next_sequence,
            }) => {
                self.sequence = next_sequence;
                Some(copy)
            }
            Some(ScriptedRead::Slow) | None => None,
        }
    }

    fn take_read(&mut self) -> Option<ClipboardCopy> {
        self.take.take()
    }

    fn write_text(&mut self, _utf8: &[u8]) -> ClipboardWriteResult {
        ClipboardWriteResult::rejected()
    }

    fn write_image(
        &mut self,
        _png: &[u8],
        _expected_sequence: Option<u32>,
    ) -> ClipboardWriteResult {
        ClipboardWriteResult::rejected()
    }

    fn write_bundle(&mut self, _utf8: &[u8], _png: &[u8]) -> ClipboardWriteResult {
        ClipboardWriteResult::rejected()
    }

    fn write_files(&mut self, _paths: &[PathBuf]) -> ClipboardWriteResult {
        ClipboardWriteResult::rejected()
    }
}

#[derive(Default)]
struct Recorder {
    states: Vec<u8>,
    logs: Vec<String>,
    offers: Vec<u32>,
    withdrawn_offers: Vec<u32>,
    user_messages: Vec<String>,
    news: Vec<String>,
    peer_states: Vec<bool>,
    progress: Vec<(u64, u64)>,
    sending: Vec<bool>,
    firmware_progress: Vec<(u32, u32)>,
    firmware_notes: Vec<(String, bool)>,
    stored_keys: Vec<Vec<u8>>,
    store_key_result: bool,
}

impl RuntimePlatform for Recorder {
    fn store_board_key(&mut self, key: &[u8]) -> bool {
        self.stored_keys.push(key.to_vec());
        self.store_key_result
    }

    fn show_state(&mut self, state: u8) {
        self.states.push(state);
    }

    fn ask_about_files(&mut self, offer: &deskhop_helper::clip::FileOffer) {
        self.offers.push(offer.id);
    }

    fn withdraw_file_question(&mut self, id: u32) {
        self.withdrawn_offers.push(id);
    }

    fn tell_user(&mut self, message: &str) {
        self.user_messages.push(message.to_owned());
    }

    fn tell_news(&mut self, message: &str) {
        self.news.push(message.to_owned());
    }

    fn show_peer(&mut self, connected: bool) {
        self.peer_states.push(connected);
    }

    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }

    fn show_progress(&mut self, received: u64, total: u64) {
        self.progress.push((received, total));
    }

    fn show_sending(&mut self, sending: bool) {
        self.sending.push(sending);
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
    fail_open: Option<String>,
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
            fail_open: None,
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
        if let Some(error) = self.state.lock().unwrap().fail_open.clone() {
            return Err(error);
        }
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
    let (mut runtime, state) = runtime_without_starting(clipboard, cursor, file_root);
    connect_runtime(&mut runtime);
    (runtime, state)
}

fn connect_runtime<C: NativeClipboard>(runtime: &mut HelperRuntime<C, Recorder>) {
    runtime.start();
    for now in (0..1_000).step_by(250) {
        runtime.set_now(now);
        runtime.pump_hid();
        runtime.tick(now);
        if runtime.session().state() == SessionState::Connected {
            break;
        }
    }

    assert!(matches!(
        runtime.session().state(),
        SessionState::Connected | SessionState::ConnectedConfigMode
    ));
}

fn runtime_without_starting<C: NativeClipboard>(
    clipboard: C,
    cursor: FakeCursor,
    file_root: PathBuf,
) -> (HelperRuntime<C, Recorder>, Arc<Mutex<BoardState>>) {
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
    let runtime = HelperRuntime::new(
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

fn whole_uf2_without_version() -> Vec<u8> {
    let mut file = whole_uf2(0);
    let metadata_page = FW_IMAGE_METADATA_OFFSET / FW_IMAGE_PAGE;
    let payload = metadata_page as usize * 512 + 32;
    file[payload..payload + 8].fill(0);
    file
}

fn runtime_board_ack(frame: &[u8], total: u32) -> Vec<u8> {
    let body = authenticated_body(frame);
    let kind = body[0];
    let offset = match kind {
        DH_CFG_IMAGE_KIND_BEGIN => 0,
        DH_CFG_IMAGE_KIND_DATA => {
            let offset = u32::from_le_bytes(body[1..5].try_into().unwrap());
            let length = u16::from_le_bytes(body[5..7].try_into().unwrap()) as u32;
            assert_eq!(
                body.len(),
                deskhop_helper::core::DH_CFG_IMAGE_DATA_HEAD_SIZE + length as usize
            );
            offset + length
        }
        DH_CFG_IMAGE_KIND_FINISH => total,
        other => panic!("unexpected firmware frame kind {other}"),
    };

    let mut ack = vec![0; deskhop_helper::core::DH_CFG_IMAGE_ACK_BODY_SIZE];
    ack[0] = kind;
    ack[1..5].copy_from_slice(&offset.to_le_bytes());
    ack
}

fn drive_runtime_firmware_to_reboot(
    runtime: &mut HelperRuntime<FakeClipboard, Recorder>,
    state: &Arc<Mutex<BoardState>>,
    uf2: &[u8],
    now_ms: u32,
) {
    let before = state.lock().unwrap().sent_frames.len();
    runtime
        .start_firmware_update(uf2)
        .expect("the valid image must start");
    for _ in 0..256 {
        let frame = state
            .lock()
            .unwrap()
            .sent_frames
            .get(before..)
            .and_then(|frames| frames.last())
            .cloned()
            .expect("the runtime must send a firmware frame");
        let ack = runtime_board_ack(&frame, FW_IMAGE_SIZE);
        state
            .lock()
            .unwrap()
            .enqueue_board_frame(DH_MSG_CFG_IMAGE_ACK, &ack, now_ms);
        runtime.pump_hid();
        if runtime.firmware_update().phase() == deskhop_helper::fw_push::Phase::Rebooting {
            return;
        }
    }
    panic!("the firmware push did not reach the reboot phase");
}

fn reconnect_runtime_after_firmware_reboot(
    runtime: &mut HelperRuntime<FakeClipboard, Recorder>,
    state: &Arc<Mutex<BoardState>>,
    start_ms: u32,
) {
    let interfaces = state.lock().unwrap().interfaces.clone();
    state.lock().unwrap().interfaces.clear();
    runtime.set_now(start_ms);
    runtime.rescan_hid();
    state.lock().unwrap().interfaces = interfaces;
    runtime.set_now(start_ms + 1);
    runtime.rescan_hid();
    for now in start_ms + 1..start_ms + 2_000 {
        runtime.set_now(now);
        runtime.pump_hid();
        runtime.tick(now);
        if runtime.session().state() == SessionState::Connected {
            return;
        }
    }
    panic!("the runtime did not reconnect after the firmware reboot");
}

fn answer_firmware_version(
    runtime: &mut HelperRuntime<FakeClipboard, Recorder>,
    state: &Arc<Mutex<BoardState>>,
    now_ms: u32,
    status: u8,
    reported: u16,
) {
    let mut value = vec![0; 10];
    value[0] = deskhop_helper::fw_update::FIRMWARE_VERSION_FIELD;
    value[1] = status;
    value[2..4].copy_from_slice(&reported.to_le_bytes());
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_CFG_VALUE, &value, now_ms);
    runtime.set_now(now_ms);
    runtime.pump_hid();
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
fn runtime_drains_the_full_hid_input_buffer_in_one_pass() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    state
        .lock()
        .unwrap()
        .responses
        .extend((0..deskhop_helper::hid_transport::INPUT_BUFFER_LIMIT).map(|_| vec![0; 64]));

    runtime.pump_hid();

    assert!(state.lock().unwrap().responses.is_empty());
}

#[test]
fn runtime_passes_the_board_drop_totals_into_clipboard_stall_diagnostics() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    let drops = DhDeviceDrops {
        reports: 2,
        inbound: 3,
        outq: 7,
        unsent: 5,
        orphans: 11,
        truncated: 13,
        relay_q: 17,
        frames_in: 19,
        reports_in: 23,
        frames_refused: 29,
        outq_priority: 4,
        outq_bad_header: 1,
    };
    let mut body = Vec::new();
    for value in [
        drops.reports,
        drops.inbound,
        drops.outq,
        drops.unsent,
        drops.orphans,
        drops.truncated,
        drops.relay_q,
        drops.outq_priority,
        drops.outq_bad_header,
        drops.frames_in,
        drops.reports_in,
        drops.frames_refused,
    ] {
        body.extend_from_slice(&value.to_le_bytes());
    }
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_DEVICE_DROPS, &body, 1_000);
    runtime.pump_hid();
    assert_eq!(runtime.session().device_drops(), Some(drops));

    let _ = runtime
        .clipboard_service_mut()
        .local_copy(deskhop_helper::clip::ClipKind::Text, b"waiting for a seal");
    runtime.tick(1_000);
    for now in (1_250..=1_000 + deskhop_helper::clip::ClipService::STALL_TIMEOUT_MS).step_by(250) {
        runtime.set_now(now);
        if now % 1_000 == 0 {
            state
                .lock()
                .unwrap()
                .enqueue_board_frame(DH_MSG_DEVICE_HEARTBEAT, &[], now);
        }
        runtime.pump_hid();
        runtime.tick(now);
        runtime.pump_hid();
    }

    assert!(
        runtime.platform().logs.iter().any(|line| {
            line.contains("a copy waiting for a seal made no progress for 30s")
                && line.contains("reports not taken 2")
                && line.contains("outbound refused 7 (priority 4, bulk 2, bad header 1)")
                && line.contains("board inbound: 23 report(s) in, 19 frame(s) accepted, 29 refused")
        }),
        "{:?}",
        runtime.platform().logs
    );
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
fn runtime_reports_receive_progress_after_the_first_file_chunk() {
    let root = std::env::temp_dir().join(format!(
        "deskhopplus-runtime-progress-{}",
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
    let mut remote = ClipService::new(
        Box::new(NoopAead),
        |bytes| bytes.fill(0x31),
        ClipService::DEFAULT_CAPACITY,
    );
    let initial = remote.local_copy_files(
        vec![FileEntry {
            name: "large.bin".to_owned(),
            size: 2 * 1024 * 1024,
        }],
        |payload| {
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
        .expect("the large file set must wait for a decision")
        .id;
    runtime.accept_files(id);

    let frames = {
        let state = state.lock().unwrap();
        state.sent_frames[consumed_frames..].to_vec()
    };
    let mut remote_outputs: VecDeque<ClipOutput> = VecDeque::new();
    for frame in frames {
        remote_outputs.extend(remote.received(frame[0], authenticated_body(&frame)));
    }
    let first_chunk = remote_outputs
        .iter()
        .find_map(|output| match output {
            ClipOutput::Send {
                kind: DH_MSG_CLIP_CHUNK,
                body,
            } => Some(body.clone()),
            _ => None,
        })
        .expect("accepting the file set must release its first chunk");
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_CLIP_CHUNK, &first_chunk, 3);
    runtime.pump_hid();
    assert!(runtime.clipboard_service().arriving().is_some());

    runtime.set_now(100);
    runtime.tick(100);
    runtime.set_now(350);
    runtime.tick_in_nested_loop(350);
    runtime.set_now(600);
    runtime.tick_in_nested_loop(600);

    assert!(
        runtime
            .platform()
            .progress
            .iter()
            .any(|(received, total)| *received > 0 && *total == 2 * 1024 * 1024)
    );
    assert_eq!(
        runtime
            .platform()
            .logs
            .iter()
            .filter(|line| line.starts_with("in a nested message loop:"))
            .collect::<Vec<_>>(),
        ["in a nested message loop: received 0%"]
    );
    let _ = std::fs::remove_dir_all(root);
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
fn runtime_reports_a_successful_firmware_restart_and_running_version() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });

    drive_runtime_firmware_to_reboot(&mut runtime, &state, &whole_uf2(1107), 10);
    assert!(
        runtime
            .platform()
            .firmware_notes
            .iter()
            .any(|(message, warning)| {
                message == "Firmware written \u{2014} waiting for the board to restart" && !warning
            })
    );

    reconnect_runtime_after_firmware_reboot(&mut runtime, &state, 20);
    answer_firmware_version(&mut runtime, &state, 2_001, 0, 1107);

    assert!(
        runtime
            .platform()
            .firmware_notes
            .iter()
            .any(|(message, warning)| {
                message == "Firmware updated: the board is running v1.7 (1107)" && !warning
            })
    );
    assert_eq!(
        runtime.firmware_update().phase(),
        deskhop_helper::fw_push::Phase::Idle
    );
}

#[test]
fn runtime_reports_when_the_restarted_board_is_still_on_the_old_version() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    drive_runtime_firmware_to_reboot(&mut runtime, &state, &whole_uf2(1107), 10);

    reconnect_runtime_after_firmware_reboot(&mut runtime, &state, 20);
    answer_firmware_version(&mut runtime, &state, 2_001, 0, 1106);

    assert!(
        runtime
            .platform()
            .firmware_notes
            .iter()
            .any(|(message, warning)| {
                message
                    == "The update did not take: the board came back on v1.6 (1106), not v1.7 (1107)"
                    && *warning
            })
    );
}

#[test]
fn runtime_explains_when_the_other_board_reverted_a_downgrade() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    drive_runtime_firmware_to_reboot(&mut runtime, &state, &whole_uf2(1107), 10);
    reconnect_runtime_after_firmware_reboot(&mut runtime, &state, 20);
    answer_firmware_version(&mut runtime, &state, 2_001, 0, 1108);

    assert!(
        runtime
            .platform()
            .firmware_notes
            .iter()
            .any(|(message, warning)| {
                message
                    == "The update did not take: the board came back on v1.8 (1108), not v1.7 (1107) \u{2014} the other board is on the newer image and put it back; both boards have to be flashed to go back a version"
                    && *warning
            })
    );
}

#[test]
fn runtime_reports_when_the_restarted_board_will_not_name_its_version() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    drive_runtime_firmware_to_reboot(&mut runtime, &state, &whole_uf2(1107), 10);
    reconnect_runtime_after_firmware_reboot(&mut runtime, &state, 20);
    answer_firmware_version(&mut runtime, &state, 2_001, 1, 0);

    assert!(
        runtime
            .platform()
            .firmware_notes
            .iter()
            .any(|(message, warning)| {
                message == "The board is back, but it would not say which firmware it is running"
                    && *warning
            })
    );
}

#[test]
fn runtime_reports_a_successful_restart_when_the_image_has_no_version_metadata() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    drive_runtime_firmware_to_reboot(&mut runtime, &state, &whole_uf2_without_version(), 10);
    reconnect_runtime_after_firmware_reboot(&mut runtime, &state, 20);
    answer_firmware_version(&mut runtime, &state, 2_001, 0, 1107);

    assert!(
        runtime
            .platform()
            .firmware_notes
            .iter()
            .any(|(message, warning)| {
                message == "Firmware updated: the board restarted into the new image, v1.7 (1107)"
                    && !warning
            })
    );
}

#[test]
fn runtime_times_out_when_the_board_does_not_return_after_firmware_reboot() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    drive_runtime_firmware_to_reboot(&mut runtime, &state, &whole_uf2(1107), 10);

    state.lock().unwrap().interfaces.clear();
    runtime.set_now(20);
    runtime.rescan_hid();
    runtime.set_now(30_021);
    runtime.tick(30_021);

    assert_eq!(
        runtime.firmware_update().phase(),
        deskhop_helper::fw_push::Phase::Idle
    );
    assert!(
        runtime
            .platform()
            .firmware_notes
            .iter()
            .any(|(message, warning)| {
                message
                    == "The board did not come back within 30 seconds of the push \u{2014} see the log"
                    && *warning
            })
    );
}

#[test]
fn runtime_reports_a_firmware_failure_when_the_session_ends_mid_push() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    runtime
        .start_firmware_update(&whole_uf2(1107))
        .expect("the valid image must start");

    state.lock().unwrap().interfaces.clear();
    runtime.set_now(20);
    runtime.rescan_hid();

    assert_eq!(
        runtime.firmware_update().phase(),
        deskhop_helper::fw_push::Phase::Failed
    );
    assert!(
        runtime
            .platform()
            .firmware_notes
            .iter()
            .any(|(message, warning)| {
                message == "Firmware update failed: the session ended partway through" && *warning
            })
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
fn runtime_does_not_pump_a_waiting_copy_while_bulk_sending_is_unavailable() {
    let clipboard = external_copy(2, |copy| {
        copy.has_text = true;
        copy.text = b"wait for the next session".to_vec();
    });
    let (mut runtime, state) = connected_runtime(clipboard);
    runtime.clipboard_mut().clipboard_mut().sequence = 2;
    runtime.clipboard_mut().clipboard_mut().owner = 17;
    state.lock().unwrap().fail_write = Some("injected HID write failure".to_owned());

    runtime.poll_clipboard();

    assert!(!runtime.session().can_send_bulk());
    assert!(
        !runtime
            .platform()
            .logs
            .iter()
            .any(|line| { line == "a clipboard frame could not be built; there is no session" })
    );
    let before = state.lock().unwrap().sent_frames.len();

    state.lock().unwrap().fail_write = None;
    runtime.set_now(1_000);
    runtime.tick(1_000);
    assert!(
        !runtime
            .platform()
            .logs
            .iter()
            .any(|line| { line == "a clipboard frame could not be built; there is no session" }),
        "a disconnected tick must not try to build a clipboard frame"
    );

    for now in (1_250..4_000).step_by(250) {
        runtime.set_now(now);
        runtime.pump_hid();
        runtime.tick(now);
        if matches!(
            runtime.session().state(),
            SessionState::Connected | SessionState::ConnectedConfigMode
        ) {
            break;
        }
    }
    assert!(matches!(
        runtime.session().state(),
        SessionState::Connected | SessionState::ConnectedConfigMode
    ));
    for now in (4_000..8_000).step_by(250) {
        runtime.set_now(now);
        runtime.pump_hid();
        runtime.tick(now);
        if state
            .lock()
            .unwrap()
            .sent_frames
            .iter()
            .skip(before)
            .any(|frame| frame[0] == DH_MSG_SEAL_OFFER)
        {
            break;
        }
    }

    assert!(
        state
            .lock()
            .unwrap()
            .sent_frames
            .iter()
            .skip(before)
            .any(|frame| frame[0] == DH_MSG_SEAL_OFFER),
        "the waiting copy must resume once a bulk-capable session returns; state={:?}, logs={:?}, frames={:?}",
        runtime.session().state(),
        runtime.platform().logs,
        &state.lock().unwrap().sent_kinds[..],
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

#[test]
fn runtime_logs_when_the_idle_rescan_is_the_recovery_path() {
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
    assert!(!runtime.transport().has_device());

    state.lock().unwrap().interfaces = interfaces;
    runtime.set_now(2_000);
    runtime.tick(2_000);

    assert!(runtime.transport().has_device());
    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line == "found by the idle rescan, with no device event to prompt it")
    );
}

#[test]
fn runtime_recovers_after_all_channels_refuse_exclusive_acquisition() {
    let (mut runtime, state) = runtime_without_starting(
        FakeClipboard {
            sequence: 1,
            owner: 0,
            writes: Vec::new(),
            snapshot: None,
        },
        FakeCursor::default(),
        std::env::temp_dir().join("deskhopplus-runtime-acquisition-refused"),
    );
    state.lock().unwrap().fail_open = Some("the channels are busy".to_owned());

    runtime.start();

    assert_eq!(runtime.session().state(), SessionState::Quiet);
    assert!(!runtime.transport().holding_channels());
    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("the channels are busy"))
    );

    state.lock().unwrap().fail_open = None;
    runtime.rescan_hid();
    for now in 0..2_000 {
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

#[test]
fn runtime_reasserts_presence_when_a_connected_config_channel_disappears() {
    let (mut runtime, state) = runtime_without_starting(
        FakeClipboard {
            sequence: 1,
            owner: 0,
            writes: Vec::new(),
            snapshot: None,
        },
        FakeCursor::default(),
        std::env::temp_dir().join("deskhopplus-runtime-config-edge"),
    );
    {
        let mut state = state.lock().unwrap();
        let mut interface = state.interfaces[0].clone();
        interface.path = "simulated-config".to_owned();
        interface.usage = channel_config_usage();
        state.interfaces = vec![interface];
    }
    connect_runtime(&mut runtime);
    assert_eq!(runtime.session().state(), SessionState::ConnectedConfigMode);

    state.lock().unwrap().interfaces.clear();
    runtime.set_now(1_000);
    runtime.rescan_hid();

    assert_eq!(
        runtime.platform().states.last(),
        Some(&deskhop_helper::words::HELPER_DEVICE_ABSENT)
    );
}

#[test]
fn runtime_accessors_and_the_platform_defaults_expose_the_owned_helpers() {
    #[derive(Default)]
    struct DefaultPlatform {
        logs: Vec<String>,
    }

    impl RuntimePlatform for DefaultPlatform {
        fn store_board_key(&mut self, _key: &[u8]) -> bool {
            true
        }

        fn show_state(&mut self, _state: u8) {}

        fn ask_about_files(&mut self, _offer: &deskhop_helper::clip::FileOffer) {}

        fn withdraw_file_question(&mut self, _id: u32) {}

        fn tell_user(&mut self, _message: &str) {}

        fn tell_news(&mut self, _message: &str) {}

        fn show_peer(&mut self, _connected: bool) {}

        fn log(&mut self, message: &str) {
            self.logs.push(message.to_owned());
        }
    }

    let mut defaults = DefaultPlatform::default();
    RuntimePlatform::show_progress(&mut defaults, 1, 2);
    RuntimePlatform::show_sending(&mut defaults, true);
    RuntimePlatform::show_firmware(&mut defaults, 3, 4);
    RuntimePlatform::note_firmware(&mut defaults, "default firmware notice", true);
    assert_eq!(defaults.logs, ["default firmware notice"]);

    let (mut runtime, _) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    runtime
        .platform_mut()
        .logs
        .push("direct platform access".to_owned());
    assert_eq!(
        runtime.platform().logs.last().map(String::as_str),
        Some("direct platform access")
    );
    runtime.session_mut().note_send_refused();
    assert_eq!(runtime.session().state(), SessionState::Connected);
    assert_eq!(
        runtime.transport_mut().mode(),
        deskhop_helper::hid_transport::DeviceMode::Normal
    );
    assert!(runtime.hid_wait_handles().is_empty());
    assert!(runtime.clipboard_service_mut().may_send());
    assert_eq!(runtime.clipboard().handled_sequence(), 1);

    runtime.tick(4_321);
    assert_eq!(runtime.last_tick(), 4_321);
    runtime.set_now(7_654);
    runtime.tick(7_654);
    assert_eq!(runtime.last_tick(), 7_654);
    assert_eq!(
        runtime.firmware_update().phase(),
        deskhop_helper::fw_push::Phase::Idle
    );
}

#[test]
fn runtime_helper_effects_reach_the_platform_and_keep_clipboard_policy_in_sync() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    runtime.platform_mut().store_key_result = true;

    assert!(HelperEffects::store_board_key(&mut runtime, &[0x5A; 32]));
    assert_eq!(runtime.platform().stored_keys.last(), Some(&vec![0x5A; 32]));

    HelperEffects::note_send_refused(&mut runtime);
    HelperEffects::show_state(&mut runtime, deskhop_helper::words::HELPER_CONNECTED);
    assert_eq!(
        runtime.platform().states.last(),
        Some(&deskhop_helper::words::HELPER_CONNECTED)
    );

    HelperEffects::tell_user(&mut runtime, "answer the file question");
    HelperEffects::tell_news(&mut runtime, "Paired");
    HelperEffects::show_peer(&mut runtime, true);
    assert_eq!(
        runtime.platform().user_messages,
        ["answer the file question"]
    );
    assert_eq!(runtime.platform().news, ["Paired"]);
    assert_eq!(runtime.platform().peer_states, [true]);

    HelperEffects::lazy_image(&mut runtime, 7, 2_000_000);
    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("prefetching remote image 7 of 2000000 bytes"))
    );
    runtime.clipboard_mut().clipboard_mut().sequence = 2;
    runtime.clipboard_mut().clipboard_mut().owner = 17;
    runtime.clipboard_mut().clipboard_mut().snapshot = Some(ClipboardCopy {
        sequence: 2,
        owner: 17,
        has_text: true,
        text: b"replacement copy".to_vec(),
        ..ClipboardCopy::default()
    });
    runtime.poll_clipboard();
    let before = state.lock().unwrap().sent_frames.len();
    HelperEffects::cancel_lazy_image(&mut runtime, 8);
    HelperEffects::cancel_lazy_image(&mut runtime, 7);
    HelperEffects::lazy_image(&mut runtime, 9, 2_000_001);
    HelperEffects::cancel_lazy_image(&mut runtime, 9);
    runtime.pump_hid();
    assert_eq!(
        state.lock().unwrap().sent_frames.len(),
        before,
        "cancelling an already replaced lazy image must not emit stale frames"
    );

    let policy = HelperEffects::clip_policy_changed(&mut runtime, 0, 20);
    assert_eq!(policy.len(), 3);
    assert!(matches!(
        &policy[0],
        ClipOutput::Note(note) if note == "clipboard sending was turned off; anything in flight was abandoned"
    ));
    assert!(matches!(
        &policy[1],
        ClipOutput::Note(note) if note == "clipboard receiving was turned off; anything in flight was abandoned"
    ));
    assert!(matches!(
        &policy[2],
        ClipOutput::Note(note) if note == "the clipboard size cap is now 20 MB"
    ));
}

#[test]
fn runtime_clipboard_effects_deliver_text_image_and_bundle_payloads() {
    let (mut runtime, _) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });

    HelperEffects::deliver_text(&mut runtime, b"hello");
    HelperEffects::deliver_image(&mut runtime, &[1, 2, 3]);
    HelperEffects::lazy_image(&mut runtime, 17, 2_000_000);
    HelperEffects::deliver_image(&mut runtime, &[4, 5, 6]);
    HelperEffects::deliver_bundle(&mut runtime, b"caption", &[7, 8]);

    assert_eq!(
        runtime.clipboard().clipboard().writes,
        ["text:hello", "image", "image", "bundle"]
    );
}

#[test]
fn runtime_logs_when_an_arriving_representation_is_not_written() {
    let (mut runtime, _) = runtime_without_starting(
        DeferredClipboard {
            sequence: 1,
            owner: 0,
            snapshot: None,
            pending: None,
            ready: false,
        },
        FakeCursor::default(),
        std::env::temp_dir().join("deskhopplus-runtime-clipboard-write-failure"),
    );
    connect_runtime(&mut runtime);

    HelperEffects::deliver_text(&mut runtime, b"hello");
    HelperEffects::deliver_image(&mut runtime, &[1, 2, 3]);
    HelperEffects::deliver_bundle(&mut runtime, b"hello", &[1, 2, 3]);

    assert_eq!(
        &runtime.platform().logs[runtime.platform().logs.len() - 3..],
        [
            "the arriving text was not written to the clipboard",
            "the arriving image was not written to the clipboard",
            "the arriving text and picture were not written to the clipboard",
        ]
    );
}

#[test]
fn runtime_abandons_a_prefetched_image_as_soon_as_a_local_copy_starts() {
    let (mut runtime, _state) = runtime_without_starting(
        DeferredClipboard {
            sequence: 1,
            owner: 0,
            snapshot: None,
            pending: None,
            ready: false,
        },
        FakeCursor::default(),
        std::env::temp_dir().join("deskhopplus-runtime-local-replacement"),
    );
    connect_runtime(&mut runtime);

    let payload = vec![0x5A; ClipService::EAGER_IMAGE_THRESHOLD as usize + 1];
    let mut remote = ClipService::new(
        Box::new(NoopAead),
        |bytes| bytes.fill(0x71),
        ClipService::DEFAULT_CAPACITY,
    );
    let seal_offer = remote
        .local_copy(deskhop_helper::clip::ClipKind::Png, &payload)
        .into_iter()
        .find_map(|output| match output {
            ClipOutput::Send {
                kind: DH_MSG_SEAL_OFFER,
                body,
            } => Some(body),
            _ => None,
        })
        .expect("the remote image must offer a seal");
    let seal_accept = runtime
        .clipboard_service_mut()
        .received(DH_MSG_SEAL_OFFER, &seal_offer)
        .into_iter()
        .find_map(|output| match output {
            ClipOutput::Send {
                kind: DH_MSG_SEAL_ACCEPT,
                body,
            } => Some(body),
            _ => None,
        })
        .expect("the local helper must accept the seal");
    let offer = remote
        .received(DH_MSG_SEAL_ACCEPT, &seal_accept)
        .into_iter()
        .find_map(|output| match output {
            ClipOutput::Send {
                kind: DH_MSG_CLIP_OFFER,
                body,
            } => Some(body),
            _ => None,
        })
        .expect("the sealed remote image must be offered");
    let image_id = runtime
        .clipboard_service_mut()
        .received(DH_MSG_CLIP_OFFER, &offer)
        .into_iter()
        .find_map(|output| match output {
            ClipOutput::LazyImage { transfer_id, .. } => Some(transfer_id),
            _ => None,
        })
        .expect("the large image must be prefetched");
    HelperEffects::lazy_image(&mut runtime, image_id, payload.len() as u64);
    assert_eq!(runtime.prefetched_image_id(), Some(image_id));

    runtime.clipboard_mut().clipboard_mut().sequence = 2;
    runtime.clipboard_mut().clipboard_mut().owner = 17;
    runtime.set_now(1_000);
    runtime.poll_clipboard();

    assert!(!runtime.clipboard().clipboard().ready);
    assert_eq!(runtime.prefetched_image_id(), None);
}

#[test]
fn runtime_reports_peer_helper_payloads_and_ignores_malformed_lengths() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });

    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_PEER_HELPER, &[1], 1);
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_PEER_HELPER, &[0], 2);
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_PEER_HELPER, &[], 3);
    runtime.pump_hid();

    assert_eq!(runtime.platform().peer_states, [true, false]);
    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line == "other computer connected")
    );
    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line == "other computer not connected")
    );
    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line == "a PEER_HELPER of 0 bytes, not 1, was ignored")
    );
}

#[test]
fn runtime_clipboard_effects_cover_images_bundles_notes_and_file_failures() {
    let image = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
    let (mut runtime, state) = connected_runtime(external_copy(2, |copy| {
        copy.has_image = true;
        copy.image = image.clone();
        copy.notes.push("image copy diagnostic".to_owned());
    }));
    runtime.clipboard_mut().clipboard_mut().sequence = 2;
    runtime.clipboard_mut().clipboard_mut().owner = 17;
    let before = state.lock().unwrap().sent_frames.len();
    runtime.poll_clipboard();
    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line == "image copy diagnostic")
    );
    assert_eq!(
        state
            .lock()
            .unwrap()
            .sent_frames
            .get(before)
            .map(|frame| frame[0]),
        Some(DH_MSG_SEAL_OFFER)
    );

    let text = b"bundle text".to_vec();
    let png = vec![0x89, b'P', b'N', b'G', 9, 8];
    let (mut bundle_runtime, bundle_state) = connected_runtime(external_copy(2, |copy| {
        copy.has_text = true;
        copy.text = text.clone();
        copy.has_image = true;
        copy.image = png.clone();
    }));
    bundle_runtime.clipboard_mut().clipboard_mut().sequence = 2;
    bundle_runtime.clipboard_mut().clipboard_mut().owner = 17;
    let bundle_before = bundle_state.lock().unwrap().sent_frames.len();
    bundle_runtime.poll_clipboard();
    assert_eq!(
        bundle_state
            .lock()
            .unwrap()
            .sent_frames
            .get(bundle_before)
            .map(|frame| frame[0]),
        Some(DH_MSG_SEAL_OFFER)
    );
    assert!(
        bundle_runtime
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("bundling"))
    );

    let root = std::env::temp_dir().join(format!(
        "deskhopplus-runtime-file-failure-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::write(&root, b"not a directory").unwrap();
    let (mut failing, _) = runtime_without_starting(
        FakeClipboard {
            sequence: 1,
            owner: 0,
            writes: Vec::new(),
            snapshot: None,
        },
        FakeCursor::default(),
        root.clone(),
    );
    failing.deliver_files(&deskhop_helper::clip::FileDelivery {
        files: vec![FileEntry {
            name: "blocked.bin".to_owned(),
            size: 1,
        }],
        bytes: vec![0],
    });
    assert!(
        failing
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("could not be written"))
    );
    std::fs::remove_file(&root).unwrap();
}

#[test]
fn runtime_reports_slow_clipboard_reads_and_their_eventual_completion() {
    let snapshot = ClipboardCopy {
        sequence: 2,
        owner: 17,
        has_text: true,
        text: b"eventually readable".to_vec(),
        ..ClipboardCopy::default()
    };
    let (mut runtime, _) = runtime_without_starting(
        DeferredClipboard {
            sequence: 1,
            owner: 0,
            snapshot: Some(snapshot),
            pending: None,
            ready: false,
        },
        FakeCursor::default(),
        std::env::temp_dir().join("deskhopplus-runtime-slow-read"),
    );
    connect_runtime(&mut runtime);
    {
        let clipboard = runtime.clipboard_mut().clipboard_mut();
        clipboard.sequence = 2;
        clipboard.owner = 17;
    }
    runtime.poll_clipboard();

    runtime.set_now(6_000);
    runtime.poll_clipboard();
    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("waited 6000 ms on simulated clipboard owner"))
    );

    runtime.clipboard_mut().clipboard_mut().ready = true;
    runtime.set_now(6_001);
    runtime.poll_clipboard();
    runtime.poll_clipboard();
    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("slow clipboard read ended after 6001 ms"))
    );
}

#[test]
fn runtime_warns_when_a_queued_copy_leaves_a_new_clipboard_read_waiting() {
    let (mut runtime, _) = runtime_without_starting(
        ScriptedClipboard {
            sequence: 1,
            owner: 0,
            reads: VecDeque::new(),
            take: None,
        },
        FakeCursor::default(),
        std::env::temp_dir().join("deskhopplus-runtime-queued-slow-read"),
    );
    connect_runtime(&mut runtime);
    {
        let clipboard = runtime.clipboard_mut().clipboard_mut();
        clipboard.sequence = 2;
        clipboard.owner = 17;
        clipboard.reads.push_back(ScriptedRead::Slow);
    }
    runtime.poll_clipboard();

    let second = ClipboardCopy {
        sequence: 2,
        owner: 17,
        has_text: true,
        text: b"first completed copy".to_vec(),
        ..ClipboardCopy::default()
    };
    let third = ClipboardCopy {
        sequence: 3,
        owner: 17,
        has_text: true,
        text: b"queued copy".to_vec(),
        ..ClipboardCopy::default()
    };
    {
        let clipboard = runtime.clipboard_mut().clipboard_mut();
        clipboard.sequence = 3;
        clipboard.take = Some(second);
        clipboard.reads.push_back(ScriptedRead::Ready {
            copy: third,
            next_sequence: 4,
        });
        clipboard.reads.push_back(ScriptedRead::Slow);
    }
    runtime.set_now(6_001);
    runtime.poll_clipboard();

    runtime.set_now(11_002);
    runtime.poll_clipboard();

    assert!(
        runtime
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("waited 5001 ms on queued clipboard owner"))
    );
}

#[test]
fn runtime_config_requests_cover_every_verbl_busy_no_session_and_timeout_logging() {
    let (mut idle, _) = runtime_without_starting(
        FakeClipboard {
            sequence: 1,
            owner: 0,
            writes: Vec::new(),
            snapshot: None,
        },
        FakeCursor::default(),
        std::env::temp_dir().join("deskhopplus-runtime-no-session"),
    );
    assert_eq!(
        idle.begin_config_request(&ApiRequest {
            method: "POST".to_owned(),
            target: "/api/field?id=1".to_owned(),
            body: String::new(),
        }),
        Err("no session with the board".to_owned())
    );

    let cases = [
        (
            ApiRequest {
                method: "POST".to_owned(),
                target: "/api/field?id=7&value=1,2,3".to_owned(),
                body: String::new(),
            },
            DH_MSG_CFG_SET,
        ),
        (
            ApiRequest {
                method: "POST".to_owned(),
                target: "/api/save".to_owned(),
                body: String::new(),
            },
            DH_MSG_CFG_SAVE,
        ),
        (
            ApiRequest {
                method: "POST".to_owned(),
                target: "/api/service?cmd=4".to_owned(),
                body: String::new(),
            },
            DH_MSG_CFG_SERVICE,
        ),
        (
            ApiRequest {
                method: "POST".to_owned(),
                target: "/api/trace?index=9&half=1".to_owned(),
                body: String::new(),
            },
            DH_MSG_CFG_TRACE,
        ),
    ];
    for (request, expected_kind) in cases {
        let (mut runtime, state) = connected_runtime(FakeClipboard {
            sequence: 1,
            owner: 0,
            writes: Vec::new(),
            snapshot: None,
        });
        let before = state.lock().unwrap().sent_frames.len();
        assert_ne!(runtime.begin_config_request(&request).unwrap(), 0);
        assert_eq!(
            state
                .lock()
                .unwrap()
                .sent_frames
                .get(before)
                .map(|frame| frame[0]),
            Some(expected_kind)
        );
    }

    let (mut runtime, _) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    assert!(
        runtime
            .begin_config_request(&ApiRequest {
                method: "POST".to_owned(),
                target: "/api/field?id=1".to_owned(),
                body: String::new(),
            })
            .is_ok()
    );
    assert_eq!(
        runtime.begin_config_request(&ApiRequest {
            method: "POST".to_owned(),
            target: "/api/field?id=2".to_owned(),
            body: String::new(),
        }),
        Err("a config request is already in flight".to_owned())
    );
    assert_eq!(
        runtime.begin_config_request(&ApiRequest {
            method: "GET".to_owned(),
            target: "/api/state".to_owned(),
            body: String::new(),
        }),
        Err("a config request is already in flight".to_owned())
    );

    let (mut invalid, _) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    assert_eq!(
        invalid.begin_config_request(&ApiRequest {
            method: "GET".to_owned(),
            target: "/api/state".to_owned(),
            body: String::new(),
        }),
        Err("the request does not name a board operation".to_owned())
    );

    let (mut timeout, _) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    let _ = timeout.begin_config_request(&ApiRequest {
        method: "POST".to_owned(),
        target: "/api/field?id=1".to_owned(),
        body: String::new(),
    });
    timeout.tick(500);
    assert!(
        timeout
            .platform()
            .logs
            .iter()
            .any(|line| line == "config request timed out: field 1")
    );
    assert_eq!(timeout.take_config_answers().len(), 1);
}

#[test]
fn runtime_refuses_config_and_firmware_work_when_the_transport_rejects_the_frame() {
    let (mut config, config_state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    config_state.lock().unwrap().fail_write = Some("config transport refused".to_owned());
    assert_eq!(
        config.begin_config_request(&ApiRequest {
            method: "POST".to_owned(),
            target: "/api/field?id=1".to_owned(),
            body: String::new(),
        }),
        Err("the config request could not be sent".to_owned())
    );
    assert!(config.take_config_answers().is_empty());

    let (mut firmware, firmware_state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    firmware_state.lock().unwrap().fail_write = Some("firmware transport refused".to_owned());
    assert_eq!(firmware.start_firmware_update(&whole_uf2(1)), Ok(()));
    assert_eq!(
        firmware.firmware_update().phase(),
        deskhop_helper::fw_push::Phase::Failed
    );
    assert!(
        firmware
            .platform()
            .firmware_notes
            .iter()
            .any(|(line, warning)| {
                line == "Firmware update failed: the frame for offset 0 could not be sent"
                    && *warning
            })
    );
}

#[test]
fn runtime_reports_the_exact_later_firmware_page_the_transport_rejects() {
    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    let before = state.lock().unwrap().sent_frames.len();
    runtime
        .start_firmware_update(&whole_uf2(1))
        .expect("a valid firmware image must start");

    let begin = state.lock().unwrap().sent_frames[before].clone();
    let begin_ack = runtime_board_ack(&begin, FW_IMAGE_SIZE);
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_CFG_IMAGE_ACK, &begin_ack, 1);
    runtime.pump_hid();
    let first_page = state.lock().unwrap().sent_frames[before + 1].clone();
    let first_body = authenticated_body(&first_page);
    assert_eq!(first_body[0], DH_CFG_IMAGE_KIND_DATA);
    assert_eq!(u32::from_le_bytes(first_body[1..5].try_into().unwrap()), 0);

    let first_ack = runtime_board_ack(&first_page, FW_IMAGE_SIZE);
    state
        .lock()
        .unwrap()
        .enqueue_board_frame(DH_MSG_CFG_IMAGE_ACK, &first_ack, 2);
    state.lock().unwrap().fail_write = Some("later firmware page refused".to_owned());
    runtime.pump_hid();

    assert_eq!(
        runtime.firmware_update().phase(),
        deskhop_helper::fw_push::Phase::Failed
    );
    assert!(
        runtime
            .platform()
            .firmware_notes
            .iter()
            .any(|(line, warning)| {
                line == "Firmware update failed: the frame for offset 3840 could not be sent"
                    && *warning
            })
    );
    assert_eq!(
        runtime
            .platform()
            .firmware_notes
            .iter()
            .filter(|(line, _)| line.starts_with("Firmware update failed:"))
            .count(),
        1
    );
}

#[test]
fn runtime_firmware_entry_points_refuse_invalid_images_and_busy_requests() {
    let (mut idle, _) = runtime_without_starting(
        FakeClipboard {
            sequence: 1,
            owner: 0,
            writes: Vec::new(),
            snapshot: None,
        },
        FakeCursor::default(),
        std::env::temp_dir().join("deskhopplus-runtime-fw-no-session"),
    );
    assert_eq!(
        idle.start_firmware_update(&whole_uf2(1)),
        Err("the helper has no session with the board".to_owned())
    );

    let (mut runtime, _) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    assert!(runtime.start_firmware_update(b"not a uf2").is_err());

    let (mut busy, _) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    assert!(
        busy.begin_config_request(&ApiRequest {
            method: "POST".to_owned(),
            target: "/api/field?id=1".to_owned(),
            body: String::new(),
        })
        .is_ok()
    );
    assert_eq!(busy.start_firmware_update(&whole_uf2(1)), Ok(()));
    assert_eq!(
        busy.firmware_update().phase(),
        deskhop_helper::fw_push::Phase::Failed
    );
    assert!(
        busy.platform()
            .logs
            .iter()
            .any(|line| { line == "firmware: the frame for offset 0 could not be sent" })
    );
    assert!(
        busy.platform()
            .firmware_notes
            .iter()
            .any(|(line, warning)| {
                line == "Firmware update failed: the frame for offset 0 could not be sent"
                    && *warning
            })
    );
}

#[test]
fn runtime_power_events_send_sleep_resume_and_report_transport_failure() {
    let (mut sleeping, sleeping_state) = runtime_without_starting(
        FakeClipboard {
            sequence: 1,
            owner: 0,
            writes: Vec::new(),
            snapshot: None,
        },
        FakeCursor::default(),
        std::env::temp_dir().join("deskhopplus-runtime-sleeping-connect"),
    );
    sleeping.power_event(deskhop_helper::host_sleep::HostSleep::SUSPEND);
    connect_runtime(&mut sleeping);
    assert!(
        sleeping_state
            .lock()
            .unwrap()
            .sent_frames
            .iter()
            .all(|frame| frame[0] != DH_MSG_HOST_SLEEP),
        "a new session while the host is asleep must not claim it is awake"
    );

    let (mut idle, _) = runtime_without_starting(
        FakeClipboard {
            sequence: 1,
            owner: 0,
            writes: Vec::new(),
            snapshot: None,
        },
        FakeCursor::default(),
        std::env::temp_dir().join("deskhopplus-runtime-power-no-session"),
    );
    idle.power_event(deskhop_helper::host_sleep::HostSleep::SUSPEND);

    let (mut runtime, state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    let before = state.lock().unwrap().sent_frames.len();
    let sleeps_before = state
        .lock()
        .unwrap()
        .sent_frames
        .iter()
        .filter(|frame| frame[0] == DH_MSG_HOST_SLEEP)
        .count();
    runtime.power_event(0);
    assert_eq!(state.lock().unwrap().sent_frames.len(), before);
    runtime.power_event(deskhop_helper::host_sleep::HostSleep::SUSPEND);
    assert_eq!(
        state
            .lock()
            .unwrap()
            .sent_frames
            .get(before)
            .map(|frame| frame[0]),
        Some(DH_MSG_HOST_SLEEP)
    );
    runtime.power_event(deskhop_helper::host_sleep::HostSleep::RESUME_SUSPEND);
    assert_eq!(
        state
            .lock()
            .unwrap()
            .sent_frames
            .iter()
            .filter(|frame| frame[0] == DH_MSG_HOST_SLEEP)
            .count(),
        sleeps_before + 2
    );

    let (mut failing, failing_state) = connected_runtime(FakeClipboard {
        sequence: 1,
        owner: 0,
        writes: Vec::new(),
        snapshot: None,
    });
    failing_state.lock().unwrap().fail_write = Some("sleep transport refused".to_owned());
    failing.power_event(deskhop_helper::host_sleep::HostSleep::SUSPEND);
    assert!(
        failing
            .platform()
            .logs
            .iter()
            .any(|line| line == "the sleep report was not sent")
    );
    assert!(!failing.session().can_send_bulk());
}
