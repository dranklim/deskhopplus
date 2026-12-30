// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! The platform-neutral helper loop.
//!
//! The Unix simulator and the Windows executable use the same joining
//! decisions: shared C owns the protocol state machines, while this module
//! carries their outputs between HID, clipboard, cursor, file storage, and the
//! platform-facing callback boundary.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;

use crate::clip::{ClipKind, ClipOutput, ClipService, FileDelivery, FileEntry, FileOffer};
use crate::clipboard_host::{ClipboardHost, NativeClipboard};
use crate::clipboard_logic::{ClipboardEffects, act_on_copy};
use crate::config_api::{ApiActionKind, ApiRequest, config_api_parse};
use crate::config_service::{Answer, ConfigService};
use crate::core;
use crate::cursor::{CursorOutput, CursorPlacement};
use crate::file_store::FileStore;
use crate::fw_push::FwVerdict;
use crate::fw_update::{FirmwareUpdate, FirmwareUpdateEvent};
use crate::hid_transport::{DeviceMode, HidEvent, HidTransport, INPUT_BUFFER_LIMIT};
use crate::host_sleep::HostSleep;
use crate::output_dispatch::{HelperEffects, OutputDispatch};
use crate::session::{HelperSession, SessionOutput};
use crate::words;

pub trait RuntimePlatform {
    fn store_board_key(&mut self, key: &[u8]) -> bool;
    fn show_state(&mut self, state: u8);
    fn ask_about_files(&mut self, offer: &FileOffer);
    fn withdraw_file_question(&mut self, id: u32);
    fn tell_user(&mut self, message: &str);
    fn tell_news(&mut self, message: &str);
    fn show_peer(&mut self, connected: bool);
    fn log(&mut self, message: &str);

    fn show_progress(&mut self, _received: u64, _total: u64) {}
    fn show_sending(&mut self, _sending: bool) {}
    fn show_firmware(&mut self, _sent: u32, _total: u32) {}

    fn note_firmware(&mut self, message: &str, _warning: bool) {
        self.log(message);
    }
}

struct RuntimeClipboardEffects<'a, P: RuntimePlatform> {
    service: &'a mut ClipService,
    pending: &'a mut VecDeque<ClipOutput>,
    platform: &'a mut P,
}

impl<P: RuntimePlatform> ClipboardEffects for RuntimeClipboardEffects<'_, P> {
    fn local_copy(&mut self, utf8: Vec<u8>) {
        self.pending
            .extend(self.service.local_copy(ClipKind::Text, &utf8));
    }

    fn local_image(&mut self, png: Vec<u8>) {
        self.pending
            .extend(self.service.local_copy(ClipKind::Png, &png));
    }

    fn local_bundle(&mut self, bundle: Vec<u8>) {
        self.pending
            .extend(self.service.local_copy(ClipKind::Bundle, &bundle));
    }

    fn local_files(
        &mut self,
        files: Vec<FileEntry>,
        provider: Box<dyn FnMut(&mut Vec<u8>) -> bool>,
    ) {
        self.pending
            .extend(self.service.local_copy_files(files, provider));
    }

    fn log(&mut self, line: &str) {
        self.platform.log(line);
    }
}

#[derive(Default)]
struct ConfigCallbacks {
    outbound: VecDeque<(u8, Vec<u8>)>,
    answers: VecDeque<(u32, Answer)>,
    logs: VecDeque<String>,
}

type PayloadQueue = Rc<RefCell<VecDeque<(u8, Vec<u8>)>>>;

#[derive(Clone, Copy)]
struct PrefetchedImage {
    id: u32,
    clipboard_sequence: u32,
}

pub struct RuntimeParts<C: NativeClipboard, P: RuntimePlatform> {
    pub session: HelperSession,
    pub transport: HidTransport,
    pub clipboard_service: ClipService,
    pub cursor: CursorPlacement,
    pub clipboard: ClipboardHost<C>,
    pub platform: P,
    pub now_ms: u32,
}

pub struct HelperRuntime<C: NativeClipboard, P: RuntimePlatform> {
    session: HelperSession,
    transport: HidTransport,
    clipboard_service: ClipService,
    cursor: CursorPlacement,
    clipboard: ClipboardHost<C>,
    config_service: ConfigService<'static>,
    config_callbacks: Rc<RefCell<ConfigCallbacks>>,
    config_answers: VecDeque<(u32, Answer)>,
    firmware: FirmwareUpdate,
    files: FileStore,
    platform: P,
    payloads: PayloadQueue,
    pending_hid: VecDeque<HidEvent>,
    pending_clip: VecDeque<ClipOutput>,
    host_sleep: HostSleep,
    now_ms: u32,
    last_tick: u32,
    last_rescan: u32,
    retry_at: Option<u32>,
    bulk_was_allowed: bool,
    prefetched_image: Option<PrefetchedImage>,
    nested_percent_logged: Option<u64>,
}

impl<C: NativeClipboard, P: RuntimePlatform> HelperRuntime<C, P> {
    pub fn new(parts: RuntimeParts<C, P>, file_root: PathBuf) -> Self {
        Self::new_with_file_store(parts, FileStore::new(file_root))
    }

    pub fn new_with_file_store(parts: RuntimeParts<C, P>, files: FileStore) -> Self {
        let RuntimeParts {
            mut session,
            transport,
            clipboard_service,
            cursor,
            clipboard,
            platform,
            now_ms,
        } = parts;
        let payloads = Rc::new(RefCell::new(VecDeque::new()));
        let sink = Rc::clone(&payloads);
        session.set_payload_sink(move |kind, body| {
            sink.borrow_mut().push_back((kind, body.to_vec()));
        });
        let config_callbacks = Rc::new(RefCell::new(ConfigCallbacks::default()));
        let send_callbacks = Rc::clone(&config_callbacks);
        let log_callbacks = Rc::clone(&config_callbacks);
        let answer_callbacks = Rc::clone(&config_callbacks);
        let config_service = ConfigService::new(
            move |kind, body| {
                send_callbacks
                    .borrow_mut()
                    .outbound
                    .push_back((kind, body.to_vec()));
                true
            },
            move |message| {
                log_callbacks
                    .borrow_mut()
                    .logs
                    .push_back(message.to_owned());
            },
            move |cookie, answer| {
                answer_callbacks
                    .borrow_mut()
                    .answers
                    .push_back((cookie, answer));
            },
        );
        Self {
            session,
            transport,
            clipboard_service,
            cursor,
            clipboard,
            config_service,
            config_callbacks,
            config_answers: VecDeque::new(),
            firmware: FirmwareUpdate::default(),
            files,
            platform,
            payloads,
            pending_hid: VecDeque::new(),
            pending_clip: VecDeque::new(),
            host_sleep: HostSleep::default(),
            now_ms,
            last_tick: now_ms,
            last_rescan: now_ms,
            retry_at: None,
            bulk_was_allowed: false,
            prefetched_image: None,
            nested_percent_logged: None,
        }
    }

    pub fn start(&mut self) {
        let events = self.transport.start();
        self.pending_hid.extend(events);
        self.drain_work();
    }

    pub fn set_now(&mut self, now_ms: u32) {
        self.now_ms = now_ms;
    }

    pub fn platform(&self) -> &P {
        &self.platform
    }

    pub fn platform_mut(&mut self) -> &mut P {
        &mut self.platform
    }

    pub fn session(&self) -> &HelperSession {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut HelperSession {
        &mut self.session
    }

    pub fn transport(&self) -> &HidTransport {
        &self.transport
    }

    pub fn transport_mut(&mut self) -> &mut HidTransport {
        &mut self.transport
    }

    pub fn hid_wait_handles(&self) -> Vec<usize> {
        self.transport.wait_handles()
    }

    pub fn clipboard_service(&self) -> &ClipService {
        &self.clipboard_service
    }

    pub fn clipboard_service_mut(&mut self) -> &mut ClipService {
        &mut self.clipboard_service
    }

    pub fn clipboard(&self) -> &ClipboardHost<C> {
        &self.clipboard
    }

    pub fn clipboard_mut(&mut self) -> &mut ClipboardHost<C> {
        &mut self.clipboard
    }

    pub fn prefetched_image_id(&self) -> Option<u32> {
        self.prefetched_image.map(|prefetched| prefetched.id)
    }

    pub fn begin_config_request(&mut self, request: &ApiRequest) -> Result<u32, String> {
        if !self.session.can_send_bulk() {
            return Err("no session with the board".to_owned());
        }
        if self.config_service.busy() {
            return Err("a config request is already in flight".to_owned());
        }

        let cookie = start_config_request(&mut self.config_service, request, self.now_ms)?;
        if self.drain_work() {
            Err("the config request could not be sent".to_owned())
        } else {
            Ok(cookie)
        }
    }

    pub fn take_config_answers(&mut self) -> Vec<(u32, Answer)> {
        self.config_answers.drain(..).collect()
    }

    pub fn start_firmware_update(&mut self, uf2: &[u8]) -> Result<(), String> {
        let session_live = self.session.can_send_bulk();
        let events =
            self.firmware
                .start(uf2, self.now_ms, &mut self.config_service, session_live)?;
        self.apply_firmware_events(events);
        self.drain_work();
        Ok(())
    }

    pub fn firmware_update(&self) -> &FirmwareUpdate {
        &self.firmware
    }

    pub fn poll_clipboard(&mut self) {
        if let Some(milliseconds) = self.clipboard.take_slow_read_end() {
            self.platform.log(&format!(
                "the slow clipboard read ended after {milliseconds} ms"
            ));
        }
        let copy = self.clipboard.poll_at(true, self.now_ms);
        if self.clipboard.take_local_replacement() {
            self.abandon_prefetched_image();
        }
        let Some(copy) = copy else {
            if let Some(milliseconds) = self.clipboard.slow_read_tick(self.now_ms) {
                let owner = self.clipboard.clipboard().slow_read_owner();
                self.platform.log(&format!(
                    "a clipboard read has waited {milliseconds} ms on {owner}, which owns the clipboard"
                ));
            }
            return;
        };
        let mut effects = RuntimeClipboardEffects {
            service: &mut self.clipboard_service,
            pending: &mut self.pending_clip,
            platform: &mut self.platform,
        };
        act_on_copy(
            copy,
            &mut effects,
            ClipService::EAGER_IMAGE_THRESHOLD as usize,
        );
        self.drain_work();
        if let Some(milliseconds) = self.clipboard.slow_read_tick(self.now_ms) {
            let owner = self.clipboard.clipboard().slow_read_owner();
            self.platform.log(&format!(
                "a clipboard read has waited {milliseconds} ms on {owner}, which owns the clipboard"
            ));
        }
    }

    fn abandon_prefetched_image(&mut self) {
        let Some(prefetched) = self.prefetched_image.take() else {
            return;
        };
        self.pending_clip.extend(
            self.clipboard_service
                .lazy_image_was_replaced(prefetched.id),
        );
    }

    pub fn accept_files(&mut self, id: u32) {
        let outputs = self.clipboard_service.accept_files(id);
        self.pending_clip.extend(outputs);
        self.drain_work();
    }

    pub fn decline_files(&mut self, id: u32) {
        let outputs = self.clipboard_service.decline_files(id);
        self.pending_clip.extend(outputs);
        self.drain_work();
    }

    pub fn abort_receive(&mut self) {
        let outputs = self.clipboard_service.abort_receive();
        self.pending_clip.extend(outputs);
        self.drain_work();
    }

    pub fn abort_send(&mut self) {
        let outputs = self.clipboard_service.abort_send();
        self.pending_clip.extend(outputs);
        self.drain_work();
    }

    pub fn pump_hid(&mut self) {
        let events = self.transport.pump_reads(INPUT_BUFFER_LIMIT);
        self.pending_hid.extend(events);
        self.drain_work();
    }

    pub fn rescan_hid(&mut self) {
        let events = self.transport.rescan();
        self.pending_hid.extend(events);
        self.drain_work();
    }

    pub fn power_event(&mut self, event: u32) {
        let Some(asleep) = self.host_sleep.power(event) else {
            return;
        };
        self.send_host_sleep(asleep);
        self.session.host_sleep(asleep != 0, self.now_ms);
        self.drain_work();
    }

    pub fn tick(&mut self, now_ms: u32) {
        self.tick_with_modal_state(now_ms, false);
    }

    pub fn tick_in_nested_loop(&mut self, now_ms: u32) {
        self.tick_with_modal_state(now_ms, true);
    }

    fn tick_with_modal_state(&mut self, now_ms: u32, nested: bool) {
        self.now_ms = now_ms;
        if self
            .retry_at
            .is_some_and(|at| now_ms.wrapping_sub(at) < 0x8000_0000)
        {
            self.retry_at = None;
            if self.transport.has_device() && !self.transport.holding_channels() {
                let events = self.transport.acquire();
                self.pending_hid.extend(events);
            }
        }
        if !self.transport.has_device() && now_ms.wrapping_sub(self.last_rescan) >= 1_000 {
            self.last_rescan = now_ms;
            let events = self.transport.rescan();
            self.pending_hid.extend(events);
            if self.transport.has_device() {
                self.platform
                    .log("found by the idle rescan, with no device event to prompt it");
            }
        }

        let outputs = self.session.tick(now_ms);
        self.process_session_outputs(&outputs);
        self.drain_work();

        self.config_service.tick(now_ms);
        self.drain_work();
        let live = self.session.can_send_bulk();
        let events = self.firmware.tick(now_ms, live, &mut self.config_service);
        self.apply_firmware_events(events);
        self.drain_work();

        self.poll_clipboard();
        if self.session.can_send_bulk() {
            let outputs = self.clipboard_service.pump();
            self.pending_clip.extend(outputs);
        }
        let drops = self.session.device_drops();
        let outputs = self.clipboard_service.tick(now_ms, drops.as_ref());
        self.pending_clip.extend(outputs);
        self.drain_work();
        self.update_progress(nested);
        self.last_tick = now_ms;
    }

    pub fn last_tick(&self) -> u32 {
        self.last_tick
    }

    fn update_progress(&mut self, nested: bool) {
        if let Some((_, received, total)) = self.clipboard_service.arriving() {
            self.platform.show_progress(received, total);
            if nested {
                let percent = received.saturating_mul(100) / total;
                if self.nested_percent_logged != Some(percent) {
                    self.nested_percent_logged = Some(percent);
                    self.platform
                        .log(&format!("in a nested message loop: received {percent}%"));
                }
            }
        } else {
            self.nested_percent_logged = None;
            self.platform.show_progress(0, 0);
        }
        self.platform
            .show_sending(self.clipboard_service.awaiting_send());
    }

    fn send_host_sleep(&mut self, asleep: u8) {
        let Some(frame) = self.session.emit(core::DH_MSG_HOST_SLEEP, &[asleep]) else {
            return;
        };
        if self.send_raw(&frame) {
            self.session.note_sent(self.now_ms);
        } else {
            self.session.note_send_refused();
            self.platform.log("the sleep report was not sent");
        }
    }

    fn process_session_outputs(&mut self, outputs: &[SessionOutput]) {
        {
            let mut dispatch = OutputDispatch::new(self);
            dispatch.apply_batch(outputs);
        }

        let live = self.session.can_send_bulk();
        if self.bulk_was_allowed && !live {
            self.pending_clip
                .extend(self.clipboard_service.session_ended());
            self.config_service.session_ended();
            let events =
                self.firmware
                    .session_changed(false, self.now_ms, &mut self.config_service);
            self.apply_firmware_events(events);
        }
        if !self.bulk_was_allowed && live {
            let events = self
                .firmware
                .session_changed(true, self.now_ms, &mut self.config_service);
            self.apply_firmware_events(events);
            if self.host_sleep.session_started() == Some(0) {
                self.send_host_sleep(0);
            }
        }
        if let Some(presence) = words::session_edge_presence(
            self.session.state().code(),
            self.transport.mode() == DeviceMode::Config,
            self.bulk_was_allowed,
            live,
        ) {
            self.platform.show_state(presence);
        }
        self.bulk_was_allowed = live;
    }

    fn drain_work(&mut self) -> bool {
        let mut refused = false;
        loop {
            let mut changed = false;
            while let Some(message) = self.config_callbacks.borrow_mut().logs.pop_front() {
                self.platform.log(&message);
                changed = true;
            }
            self.process_config_answers();
            let (flushed, frame_refused) = self.flush_config_outbound();
            if flushed {
                changed = true;
            }
            refused |= frame_refused;
            while let Some(output) = self.pending_clip.pop_front() {
                let mut dispatch = OutputDispatch::new(self);
                dispatch.emit(&output);
                changed = true;
            }
            while let Some(event) = self.pending_hid.pop_front() {
                let outputs = self.handle_hid_event(event);
                self.process_session_outputs(&outputs);
                changed = true;
            }
            loop {
                let payload = self.payloads.borrow_mut().pop_front();
                let Some((kind, body)) = payload else {
                    break;
                };
                self.handle_payload(kind, &body);
                changed = true;
            }
            if !changed {
                break;
            }
        }
        refused
    }

    fn handle_hid_event(&mut self, event: HidEvent) -> Vec<SessionOutput> {
        match event {
            HidEvent::Log(message) => {
                self.platform.log(&message);
                Vec::new()
            }
            HidEvent::DeviceAppeared(mode) => self
                .session
                .device_appeared(mode == DeviceMode::Config, self.now_ms),
            HidEvent::DeviceDisappeared => self.session.device_disappeared(self.now_ms),
            HidEvent::ChannelsAcquired(count) => self.session.channels_acquired(count, self.now_ms),
            HidEvent::AcquisitionRefused { acquired, of } => {
                self.session.acquisition_refused(acquired, of, self.now_ms)
            }
            HidEvent::Received { channel, report } => {
                self.session.received(channel, &report, self.now_ms)
            }
            HidEvent::TransportFailed(reason) => {
                self.platform.log(&format!("transport failed: {reason}"));
                self.session.transport_failed(self.now_ms)
            }
        }
    }

    fn handle_payload(&mut self, kind: u8, body: &[u8]) {
        if kind == core::DH_MSG_ARRIVAL {
            self.platform.log("arrival received");
            let outputs = self.clipboard_service.user_is_here();
            self.pending_clip.extend(outputs);
            return;
        }
        let mut dispatch = OutputDispatch::new(self);
        if dispatch.peer_status(kind, body) {
            return;
        }

        if let Some(outputs) = self.cursor.received(kind, body) {
            self.apply_cursor_outputs(outputs);
            let outputs = self.clipboard_service.user_is_here();
            self.pending_clip.extend(outputs);
            return;
        }

        if self.config_service.received(kind, body, self.now_ms) {
            return;
        }

        let outputs = self.clipboard_service.received(kind, body);
        self.pending_clip.extend(outputs);
    }

    fn process_config_answers(&mut self) {
        loop {
            let answer = self.config_callbacks.borrow_mut().answers.pop_front();
            let Some((cookie, answer)) = answer else {
                return;
            };
            let request_matches = cookie != 0 && cookie == self.firmware.request_cookie();
            let version_matches = cookie != 0 && cookie == self.firmware.version_cookie();
            if request_matches || version_matches {
                let events =
                    self.firmware
                        .answer(cookie, answer, self.now_ms, &mut self.config_service);
                self.apply_firmware_events(events);
            } else {
                self.config_answers.push_back((cookie, answer));
            }
        }
    }

    fn flush_config_outbound(&mut self) -> (bool, bool) {
        let mut flushed = false;
        let mut refused = false;
        loop {
            let item = self.config_callbacks.borrow_mut().outbound.pop_front();
            let Some((kind, body)) = item else {
                return (flushed, refused);
            };
            let accepted = {
                let mut dispatch = OutputDispatch::new(self);
                dispatch.send_payload(kind, &body, "a config or firmware frame", "")
            };
            if !accepted {
                let cookie = self.config_service.send_refused();
                let events = self.firmware.request_refused(cookie);
                self.apply_firmware_events(events);
                refused = true;
            }
            flushed = true;
        }
    }

    fn apply_firmware_events(&mut self, events: Vec<FirmwareUpdateEvent>) {
        for event in events {
            match event {
                FirmwareUpdateEvent::Started {
                    total,
                    crc32,
                    version,
                } => {
                    self.platform.log(&format!(
                        "firmware: {total} bytes, crc 0x{crc32:08x} \u{2014} sending"
                    ));
                    self.platform.show_firmware(0, total);
                    let version = version
                        .map(|version| format!("{} ", words::version_text(version)))
                        .unwrap_or_default();
                    self.platform.tell_news(&format!(
                        "Sending firmware {version}to the board. The tray icon shows how far it has got."
                    ));
                }
                FirmwareUpdateEvent::DataQueued { offset, total } => {
                    self.platform.log(&format!("firmware: {offset} of {total}"));
                }
                FirmwareUpdateEvent::Progress { sent, total } => {
                    self.platform.show_firmware(sent, total);
                }
                FirmwareUpdateEvent::Written { .. } => {
                    self.platform
                        .log("firmware: written and verified; the board is restarting into it");
                    self.platform.show_firmware(0, 0);
                    self.platform.note_firmware(
                        "Firmware written \u{2014} waiting for the board to restart",
                        false,
                    );
                }
                FirmwareUpdateEvent::BoardWentDown => {
                    self.platform
                        .log("firmware: the board went down to restart into the new image");
                }
                FirmwareUpdateEvent::BoardReturned => {
                    self.platform
                        .log("firmware: the board is back; asking which version it is running");
                }
                FirmwareUpdateEvent::VersionRequested => {
                    self.platform
                        .log("firmware: asked the board which version it is running");
                }
                FirmwareUpdateEvent::Finished {
                    verdict,
                    reported,
                    expected_version,
                } => {
                    self.platform.show_firmware(0, 0);
                    let running = words::version_text(reported);
                    let (message, warning) = match verdict {
                        FwVerdict::NotAnswered => {
                            self.platform.log(
                                "firmware: the board would not say which version it is running",
                            );
                            (
                                "The board is back, but it would not say which firmware it is running"
                                    .to_owned(),
                                true,
                            )
                        }
                        FwVerdict::UpdatedUnnamed => {
                            self.platform.log(&format!(
                                "firmware: the board is back on {running}; the image named no version"
                            ));
                            (
                                format!(
                                    "Firmware updated: the board restarted into the new image, {running}"
                                ),
                                false,
                            )
                        }
                        FwVerdict::Updated => {
                            self.platform.log(&format!(
                                "firmware: the board is running {running}, as sent"
                            ));
                            (
                                format!("Firmware updated: the board is running {running}"),
                                false,
                            )
                        }
                        FwVerdict::DidNotTake => {
                            let expected = expected_version.unwrap_or(0);
                            self.platform.log(&format!(
                                "firmware: the board is running {running} but the image said {}",
                                words::version_text(expected)
                            ));
                            let tail = if reported > expected {
                                " \u{2014} the other board is on the newer image and put it back; both boards have to be flashed to go back a version"
                            } else {
                                ""
                            };
                            (
                                format!(
                                    "The update did not take: the board came back on {running}, not {}{tail}",
                                    words::version_text(expected)
                                ),
                                true,
                            )
                        }
                    };
                    self.platform.note_firmware(&message, warning);
                }
                FirmwareUpdateEvent::Failed(reason) => {
                    self.platform.log(&format!("firmware: {reason}"));
                    self.platform.show_firmware(0, 0);
                    self.platform
                        .note_firmware(&format!("Firmware update failed: {reason}"), true);
                }
                FirmwareUpdateEvent::TimedOut => {
                    self.platform
                        .log("firmware: the board has not said which version it is running");
                    self.platform.show_firmware(0, 0);
                    self.platform.note_firmware(
                        "The board did not come back within 30 seconds of the push \u{2014} see the log",
                        true,
                    );
                }
            }
        }
    }

    fn apply_cursor_outputs(&mut self, outputs: Vec<CursorOutput>) {
        for output in outputs {
            match output {
                CursorOutput::Log(message) => self.platform.log(&message),
                CursorOutput::Respond { kind, body } => {
                    let channel_count = self
                        .session
                        .negotiated()
                        .map_or(1, |negotiated| negotiated.channel_count);
                    let Self {
                        session,
                        transport,
                        pending_hid,
                        platform,
                        now_ms,
                        ..
                    } = self;
                    apply_cursor_reply(session, platform, *now_ms, kind, &body, |frame| {
                        send_transport_frame(transport, pending_hid, channel_count, frame)
                    });
                }
            }
        }
    }

    fn send_raw(&mut self, frame: &[u8]) -> bool {
        let count = self
            .session
            .negotiated()
            .map_or(1, |negotiated| negotiated.channel_count);
        match send_transport_frame(&mut self.transport, &mut self.pending_hid, count, frame) {
            Ok(()) => true,
            Err(error) => {
                self.platform
                    .log(&format!("frame was not taken by the transport: {error}"));
                false
            }
        }
    }
}

fn send_transport_frame(
    transport: &mut HidTransport,
    pending: &mut VecDeque<HidEvent>,
    channel_count: u8,
    frame: &[u8],
) -> Result<(), String> {
    let result = transport.send_frame(frame, channel_count);
    pending.extend(transport.take_events());
    result
}

impl<C: NativeClipboard, P: RuntimePlatform> HelperEffects for HelperRuntime<C, P> {
    fn store_board_key(&mut self, key: &[u8]) -> bool {
        self.platform.store_board_key(key)
    }

    fn acquire_channels(&mut self) {
        let events = self.transport.acquire();
        self.pending_hid.extend(events);
    }

    fn release_channels(&mut self) {
        self.transport.release();
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        self.send_raw(frame)
    }

    fn build_frame(&mut self, kind: u8, body: &[u8]) -> Option<Vec<u8>> {
        self.session.emit(kind, body)
    }

    fn note_sent(&mut self) {
        self.session.note_sent(self.now_ms);
    }

    fn note_send_refused(&mut self) {
        self.session.note_send_refused();
    }

    fn show_state(&mut self, state: u8) {
        self.platform.show_state(words::presence_state(
            state,
            self.transport.mode() == DeviceMode::Config,
            self.session.can_send_bulk(),
        ));
    }

    fn deliver_text(&mut self, utf8: &[u8]) {
        if !self.clipboard.deliver_text(utf8.to_vec()) {
            self.platform
                .log("the arriving text was not written to the clipboard");
        }
    }

    fn deliver_image(&mut self, png: &[u8]) {
        let expected = self
            .prefetched_image
            .take()
            .map(|prefetched| prefetched.clipboard_sequence);
        if !self.clipboard.deliver_image(png.to_vec(), expected) {
            self.platform
                .log("the arriving image was not written to the clipboard");
        }
    }

    fn deliver_bundle(&mut self, utf8: &[u8], png: &[u8]) {
        if !self.clipboard.deliver_bundle(utf8.to_vec(), png.to_vec()) {
            self.platform
                .log("the arriving text and picture were not written to the clipboard");
        }
    }

    fn lazy_image(&mut self, id: u32, total: u64) {
        self.prefetched_image = Some(PrefetchedImage {
            id,
            clipboard_sequence: self.clipboard.current_sequence(),
        });
        self.platform.log(&format!(
            "prefetching remote image {id} of {total} bytes without claiming the Windows clipboard"
        ));
        self.pending_clip
            .extend(self.clipboard_service.request_lazy_image(id));
    }

    fn cancel_lazy_image(&mut self, id: u32) {
        if self
            .prefetched_image
            .is_some_and(|prefetched| prefetched.id == id)
        {
            self.prefetched_image = None;
        }
    }

    fn ask_about_files(&mut self, offer: &FileOffer) {
        self.platform.log(&format!(
            "{} file(s), {} bytes, offered from the other computer; waiting for an answer here before anything crosses",
            offer.files.len(),
            offer.total
        ));
        self.platform.ask_about_files(offer);
    }

    fn tell_user(&mut self, message: &str) {
        self.platform.log(message);
        self.platform.tell_user(message);
    }

    fn tell_news(&mut self, message: &str) {
        self.platform.log(message);
        self.platform.tell_news(message);
    }

    fn show_peer(&mut self, connected: bool) {
        self.platform.show_peer(connected);
    }

    fn withdraw_file_question(&mut self, id: u32) {
        self.platform.withdraw_file_question(id);
    }

    fn deliver_files(&mut self, delivery: &FileDelivery) {
        let Some(written) = self.files.write(delivery) else {
            self.platform.log(&format!(
                "{} file(s) arrived and could not be written; nothing was put on the clipboard",
                delivery.files.len()
            ));
            return;
        };
        self.clipboard.deliver_files(written.paths);
    }

    fn schedule_retry(&mut self, after_ms: u32) {
        self.retry_at = Some(self.now_ms.wrapping_add(after_ms));
    }

    fn clip_policy_changed(&mut self, flags: u8, cap_mb: u8) -> Vec<ClipOutput> {
        let mut outputs = self.clipboard_service.policy_changed(flags);
        outputs.extend(self.clipboard_service.capacity_changed(cap_mb));
        outputs
    }

    fn log(&mut self, message: &str) {
        self.platform.log(message);
    }
}

fn start_config_request(
    service: &mut ConfigService<'_>,
    request: &ApiRequest,
    now_ms: u32,
) -> Result<u32, String> {
    let action = config_api_parse(request);
    let cookie = match action.kind {
        ApiActionKind::Read => service.read(action.id, now_ms),
        ApiActionKind::Write => service.write(action.id, &action.value, now_ms),
        ApiActionKind::Save => service.save(now_ms),
        ApiActionKind::Service => service.service(action.id, now_ms),
        ApiActionKind::Trace => service.trace(action.id, action.half, now_ms),
        _ => return Err("the request does not name a board operation".to_owned()),
    };
    if cookie == 0 {
        return Err("the config request could not be sent".to_owned());
    }
    Ok(cookie)
}

fn emit_cursor_reply(
    session: &mut HelperSession,
    platform: &mut dyn RuntimePlatform,
    kind: u8,
    body: &[u8],
) -> Option<Vec<u8>> {
    let frame = session.emit(kind, body);
    if frame.is_none() {
        platform.log("a cursor reply could not be built; there is no session");
    }
    frame
}

fn apply_cursor_reply(
    session: &mut HelperSession,
    platform: &mut dyn RuntimePlatform,
    now_ms: u32,
    kind: u8,
    body: &[u8],
    send: impl FnOnce(&[u8]) -> Result<(), String>,
) {
    let Some(frame) = emit_cursor_reply(session, platform, kind, body) else {
        return;
    };
    match send(&frame) {
        Ok(()) => session.note_sent(now_ms),
        Err(error) => {
            session.note_send_refused();
            platform.log(&format!("frame was not taken by the transport: {error}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulator::SimulatedPair;

    #[derive(Default)]
    struct TestPlatform {
        logs: Vec<String>,
    }

    impl RuntimePlatform for TestPlatform {
        fn store_board_key(&mut self, _key: &[u8]) -> bool {
            true
        }

        fn show_state(&mut self, _state: u8) {}

        fn ask_about_files(&mut self, _offer: &FileOffer) {}

        fn withdraw_file_question(&mut self, _id: u32) {}

        fn tell_user(&mut self, _message: &str) {}

        fn tell_news(&mut self, _message: &str) {}

        fn show_peer(&mut self, _connected: bool) {}

        fn log(&mut self, message: &str) {
            self.logs.push(message.to_owned());
        }
    }

    #[test]
    #[allow(clippy::needless_borrows_for_generic_args)]
    fn cursor_replies_are_sent_only_while_the_session_is_live() {
        let mut pair = SimulatedPair::new();
        pair.acquire(0);
        assert!(pair.session().can_send_bulk());
        let mut platform = TestPlatform::default();
        let sent = std::cell::Cell::new(0);
        let mut send = |_: &[u8]| {
            sent.set(sent.get() + 1);
            Ok(())
        };

        apply_cursor_reply(
            pair.session_mut(),
            &mut platform,
            1,
            core::DH_MSG_POS_RESPONSE,
            &[0],
            &mut send,
        );
        assert_eq!(sent.get(), 1);

        pair.session_mut().device_disappeared(2);
        apply_cursor_reply(
            pair.session_mut(),
            &mut platform,
            3,
            core::DH_MSG_POS_RESPONSE,
            &[0],
            &mut send,
        );

        assert_eq!(sent.get(), 1);
        assert_eq!(
            platform.logs,
            ["a cursor reply could not be built; there is no session"]
        );
    }

    #[test]
    fn a_config_request_that_the_board_channel_cannot_take_is_an_error() {
        let send_now = Rc::new(RefCell::new(false));
        let send_flag = Rc::clone(&send_now);
        let done_count = Rc::new(RefCell::new(0));
        let done_out = Rc::clone(&done_count);
        let mut service = ConfigService::new(
            move |_, _| *send_flag.borrow(),
            |_| {},
            move |_, _| {
                *done_out.borrow_mut() += 1;
            },
        );

        assert_eq!(
            start_config_request(
                &mut service,
                &ApiRequest {
                    method: "POST".to_owned(),
                    target: "/api/field?id=7".to_owned(),
                    body: String::new(),
                },
                10,
            ),
            Err("the config request could not be sent".to_owned())
        );

        *send_now.borrow_mut() = true;
        assert_ne!(service.save(10), 0);
        service.tick(510);
        assert_eq!(*done_count.borrow(), 1);
    }

    #[test]
    fn every_required_platform_callback_is_callable() {
        let mut platform = TestPlatform::default();
        assert!(RuntimePlatform::store_board_key(&mut platform, &[0x66; 32]));
        RuntimePlatform::show_state(&mut platform, 1);
        RuntimePlatform::ask_about_files(
            &mut platform,
            &FileOffer {
                id: 1,
                total: 0,
                files: Vec::new(),
            },
        );
        RuntimePlatform::withdraw_file_question(&mut platform, 1);
        RuntimePlatform::tell_user(&mut platform, "user");
        RuntimePlatform::tell_news(&mut platform, "news");
        RuntimePlatform::show_peer(&mut platform, true);
        RuntimePlatform::log(&mut platform, "log");
        assert_eq!(platform.logs, ["log"]);
    }
}
