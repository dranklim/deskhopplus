// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use deskhop_helper::core::{
    DH_MSG_CLIP_CHUNK, DH_MSG_HELLO, DH_REPORT_FRAME_CONTINUES, DH_REPORT_FRAME_START,
};
use deskhop_helper::hid_transport::{
    Collection, DeviceMode, HidBackend, HidChannel, HidEvent, HidInterface, HidTransport,
    classify_collection, discover,
};

const VENDOR: u16 = 0x1209;
const PRODUCT: u16 = 0xD35C;
const PAGE: u16 = 0xFF00;
const NORMAL_USAGE: u16 = 0x20;
const CONFIG_API_USAGE: u16 = 0x10;
const CONFIG_USAGE: u16 = 0x30;

#[derive(Default)]
struct BackendState {
    interfaces: Vec<HidInterface>,
    fail_enumerate: Option<String>,
    fail_open: HashMap<String, String>,
    fail_read: HashMap<String, String>,
    fail_write: HashMap<String, String>,
    open_warnings: HashMap<String, Vec<String>>,
    opened: Vec<String>,
    writes: HashMap<String, Vec<Vec<u8>>>,
    reads: HashMap<String, VecDeque<Vec<u8>>>,
}

struct FakeBackend(Arc<Mutex<BackendState>>);

impl HidBackend for FakeBackend {
    fn enumerate(&mut self) -> Result<Vec<HidInterface>, String> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_enumerate.take() {
            return Err(error);
        }
        Ok(state.interfaces.clone())
    }

    fn open(&mut self, interface: &HidInterface) -> Result<Box<dyn HidChannel>, String> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_open.remove(&interface.path) {
            return Err(error);
        }
        state.opened.push(interface.path.clone());
        Ok(Box::new(FakeChannel {
            path: interface.path.clone(),
            state: Arc::clone(&self.0),
            open_warnings: state
                .open_warnings
                .remove(&interface.path)
                .unwrap_or_default(),
        }))
    }
}

struct FakeChannel {
    path: String,
    state: Arc<Mutex<BackendState>>,
    open_warnings: Vec<String>,
}

impl HidChannel for FakeChannel {
    fn take_open_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.open_warnings)
    }

    fn poll_report(&mut self, _timeout_ms: u32) -> Result<Option<Vec<u8>>, String> {
        let mut state = self.state.lock().unwrap();
        if let Some(error) = state.fail_read.remove(&self.path) {
            return Err(error);
        }
        Ok(state
            .reads
            .get_mut(&self.path)
            .and_then(VecDeque::pop_front))
    }

    fn write_report(&mut self, report: &[u8], _timeout_ms: u32) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if let Some(error) = state.fail_write.remove(&self.path) {
            return Err(error);
        }
        state
            .writes
            .entry(self.path.clone())
            .or_default()
            .push(report.to_vec());
        Ok(())
    }

    fn wait_handle(&self) -> Option<usize> {
        Some(0xCAFE)
    }
}

impl Drop for FakeChannel {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap();
        if let Some(index) = state.opened.iter().position(|path| path == &self.path) {
            state.opened.swap_remove(index);
        }
    }
}

fn interface(path: &str, serial: &str, usage: u16) -> HidInterface {
    HidInterface {
        path: path.to_owned(),
        serial: serial.to_owned(),
        vendor_id: VENDOR,
        product_id: PRODUCT,
        usage_page: PAGE,
        usage,
        input_report_bytes: 65,
        output_report_bytes: 65,
    }
}

fn backend(interfaces: Vec<HidInterface>) -> (Arc<Mutex<BackendState>>, FakeBackend) {
    let state = Arc::new(Mutex::new(BackendState {
        interfaces,
        ..BackendState::default()
    }));
    (Arc::clone(&state), FakeBackend(state))
}

#[test]
fn collection_identity_and_the_mode_hold_rule_match_the_shared_channel_contract() {
    assert_eq!(
        classify_collection(VENDOR, PRODUCT, PAGE, NORMAL_USAGE),
        Collection::NormalChannel
    );
    assert_eq!(
        classify_collection(VENDOR, PRODUCT, PAGE, NORMAL_USAGE + 1),
        Collection::NormalChannel
    );
    assert_eq!(
        classify_collection(VENDOR, PRODUCT, PAGE, CONFIG_USAGE),
        Collection::ConfigChannel
    );
    assert_eq!(
        classify_collection(VENDOR, PRODUCT, PAGE, CONFIG_API_USAGE),
        Collection::ConfigApi
    );
    assert_eq!(
        classify_collection(VENDOR, PRODUCT, PAGE, NORMAL_USAGE + 2),
        Collection::None
    );
    assert_eq!(
        classify_collection(VENDOR + 1, PRODUCT, PAGE, NORMAL_USAGE),
        Collection::None
    );
    assert_eq!(
        classify_collection(VENDOR, PRODUCT + 1, PAGE, NORMAL_USAGE),
        Collection::None
    );
    assert_eq!(
        classify_collection(VENDOR, PRODUCT, PAGE + 1, NORMAL_USAGE),
        Collection::None
    );

    assert_eq!(
        discover(DeviceMode::None, 0, 0, 1, false).mode,
        DeviceMode::Config
    );
    assert_eq!(
        discover(DeviceMode::None, 0, 1, 0, true).mode,
        DeviceMode::Config
    );
    assert_eq!(
        discover(DeviceMode::Normal, 2, 1, 1, false).mode,
        DeviceMode::Normal
    );
    assert_eq!(
        discover(DeviceMode::Config, 2, 0, 0, true).mode,
        DeviceMode::Normal
    );
    let gone = discover(DeviceMode::Config, 0, 0, 0, false);
    assert!(gone.disappeared);
}

#[test]
fn channel_acquisition_is_all_or_none_and_recovers_on_a_later_rescan() {
    let (state, backend) = backend(vec![
        interface("normal-0", "board-a", NORMAL_USAGE),
        interface("normal-1", "board-a", NORMAL_USAGE + 1),
        interface("unrelated", "board-a", NORMAL_USAGE + 2),
    ]);
    state
        .lock()
        .unwrap()
        .fail_open
        .insert("normal-1".to_owned(), "channel is held".to_owned());

    let mut transport = HidTransport::new(Box::new(backend));
    let events = transport.start();
    assert!(events.contains(&HidEvent::DeviceAppeared(DeviceMode::Normal)));
    assert!(transport.has_device());
    assert!(!transport.holding_channels());

    let refused = transport.acquire();
    assert!(refused.contains(&HidEvent::AcquisitionRefused { acquired: 1, of: 2 }));
    assert!(!transport.holding_channels());
    assert!(state.lock().unwrap().opened.is_empty());

    let acquired = transport.acquire();
    assert!(acquired.contains(&HidEvent::ChannelsAcquired(2)));
    assert!(transport.holding_channels());
    assert_eq!(state.lock().unwrap().opened.len(), 2);
}

#[test]
fn native_open_warnings_are_emitted_with_the_acquired_channel_set() {
    let (state, backend) = backend(vec![
        interface("normal-0", "board-a", NORMAL_USAGE),
        interface("normal-1", "board-a", NORMAL_USAGE + 1),
    ]);
    state.lock().unwrap().open_warnings.insert(
        "normal-0".to_owned(),
        vec!["could not deepen the input report buffer: win32 error 87".to_owned()],
    );
    let mut transport = HidTransport::new(Box::new(backend));
    transport.start();

    let events = transport.acquire();

    assert!(events.contains(&HidEvent::Log(
        "could not deepen the input report buffer: win32 error 87".to_owned()
    )));
    assert!(events.contains(&HidEvent::ChannelsAcquired(2)));
}

#[test]
fn rescan_retries_acquisition_when_an_existing_device_was_previously_refused() {
    let (state, backend) = backend(vec![
        interface("normal-0", "board-a", NORMAL_USAGE),
        interface("normal-1", "board-a", NORMAL_USAGE + 1),
    ]);
    state
        .lock()
        .unwrap()
        .fail_open
        .insert("normal-1".to_owned(), "channel is held".to_owned());

    let mut transport = HidTransport::new(Box::new(backend));
    transport.start();
    assert!(
        transport
            .acquire()
            .iter()
            .any(|event| { matches!(event, HidEvent::AcquisitionRefused { acquired: 1, of: 2 }) })
    );

    let events = transport.rescan();

    assert!(events.contains(&HidEvent::ChannelsAcquired(2)));
    assert!(transport.holding_channels());
}

#[test]
fn config_mode_transitions_release_the_old_set_and_require_the_new_mode() {
    let (state, backend) = backend(vec![interface("config-api", "board-a", CONFIG_API_USAGE)]);
    let mut transport = HidTransport::new(Box::new(backend));
    let events = transport.start();
    assert!(events.contains(&HidEvent::DeviceAppeared(DeviceMode::Config)));
    assert!(!transport.has_device());

    state
        .lock()
        .unwrap()
        .interfaces
        .push(interface("config-channel", "board-a", CONFIG_USAGE));
    let events = transport.rescan();
    assert!(events.contains(&HidEvent::DeviceAppeared(DeviceMode::Config)));
    let events = transport.acquire();
    assert!(events.contains(&HidEvent::ChannelsAcquired(1)));
    assert_eq!(transport.mode(), DeviceMode::Config);
    assert!(transport.holding_channels());

    state.lock().unwrap().interfaces = vec![
        interface("normal-0", "board-a", NORMAL_USAGE),
        interface("normal-1", "board-a", NORMAL_USAGE + 1),
    ];
    let events = transport.rescan();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, HidEvent::TransportFailed(_)))
    );
    assert!(events.contains(&HidEvent::DeviceAppeared(DeviceMode::Normal)));
    assert_eq!(transport.mode(), DeviceMode::Normal);
    assert!(state.lock().unwrap().opened.is_empty());
}

#[test]
fn frame_reports_are_padded_and_only_clip_chunks_stripe_across_channels() {
    let (state, backend) = backend(vec![
        interface("normal-0", "board-a", NORMAL_USAGE),
        interface("normal-1", "board-a", NORMAL_USAGE + 1),
    ]);
    let mut transport = HidTransport::new(Box::new(backend));
    transport.start();
    transport.acquire();

    let chunk = vec![0x5A; 70];
    let mut chunk_frame = vec![DH_MSG_CLIP_CHUNK, 0, 0, 0];
    chunk_frame.extend_from_slice(&chunk);
    transport.send_frame(&chunk_frame, 2).unwrap();
    transport.send_frame(&chunk_frame, 2).unwrap();

    let hello = vec![DH_MSG_HELLO, 0, 0, 0];
    transport.send_frame(&hello, 2).unwrap();

    let state = state.lock().unwrap();
    assert_eq!(state.writes["normal-0"].len(), 3);
    assert_eq!(state.writes["normal-1"].len(), 2);
    for reports in state.writes.values() {
        for report in reports {
            assert_eq!(report.len(), 64);
        }
    }
    let first = &state.writes["normal-0"][0];
    assert_eq!(first[0], DH_REPORT_FRAME_START);
    assert_eq!(&first[1..], &chunk_frame[..63]);
    let second = &state.writes["normal-0"][1];
    assert_eq!(second[0], DH_REPORT_FRAME_CONTINUES);
    assert_eq!(&second[1..12], &chunk_frame[63..]);
    assert!(second[12..].iter().all(|byte| *byte == 0));
}

#[test]
fn completed_reports_are_forwarded_exactly_once_on_their_channel() {
    let (state, backend) = backend(vec![
        interface("normal-0", "board-a", NORMAL_USAGE),
        interface("normal-1", "board-a", NORMAL_USAGE + 1),
    ]);
    let report = vec![0xA5; 64];
    state
        .lock()
        .unwrap()
        .reads
        .entry("normal-1".to_owned())
        .or_default()
        .push_back(report.clone());

    let mut transport = HidTransport::new(Box::new(backend));
    transport.start();
    transport.acquire();

    assert_eq!(
        transport.pump_reads(8),
        vec![HidEvent::Received { channel: 1, report }]
    );
    assert!(
        !transport
            .pump_reads(8)
            .iter()
            .any(|event| matches!(event, HidEvent::Received { .. }))
    );
}

struct DefaultHandleChannel;

impl HidChannel for DefaultHandleChannel {
    fn poll_report(&mut self, _timeout_ms: u32) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }

    fn write_report(&mut self, _report: &[u8], _timeout_ms: u32) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn missing_identities_and_channels_fail_without_holding_any_device() {
    assert_eq!(HidChannel::wait_handle(&DefaultHandleChannel), None);

    let (state, empty_backend) = backend(Vec::new());
    let mut empty = HidTransport::new(Box::new(empty_backend));
    assert!(empty.start().is_empty());
    assert!(empty.acquire().is_empty());
    empty.stop();

    state.lock().unwrap().fail_enumerate = Some("enumeration failed".to_owned());
    assert_eq!(
        empty.start(),
        vec![HidEvent::Log(
            "could not enumerate HID interfaces: enumeration failed".to_owned()
        )]
    );

    let (_, backend) = backend(vec![interface("only-second", "board-a", NORMAL_USAGE + 1)]);
    let mut incomplete = HidTransport::new(Box::new(backend));
    let appeared = incomplete.start();
    assert!(appeared.contains(&HidEvent::DeviceAppeared(DeviceMode::Normal)));
    assert!(incomplete.has_device());
    assert!(!incomplete.holding_channels());
    let acquired = incomplete.acquire();
    assert!(acquired.contains(&HidEvent::AcquisitionRefused { acquired: 0, of: 1 }));
}

#[test]
fn send_read_write_and_report_size_failures_reach_the_runtime_as_events() {
    let (state, simulated_backend) = backend(vec![
        interface("normal-0", "board-a", NORMAL_USAGE),
        interface("normal-1", "board-a", NORMAL_USAGE + 1),
    ]);
    let mut transport = HidTransport::new(Box::new(simulated_backend));
    transport.start();
    transport.acquire();
    assert!(transport.acquire().is_empty());
    assert_eq!(transport.wait_handles(), vec![0xCAFE, 0xCAFE]);
    assert_eq!(
        transport.send_frame(&[], 2).unwrap_err(),
        "cannot send an empty frame"
    );
    assert_eq!(
        transport
            .send_frame(&[DH_MSG_HELLO, 0, 0, 0], 0)
            .unwrap_err(),
        "the complete channel set is not held"
    );

    state
        .lock()
        .unwrap()
        .fail_write
        .insert("normal-0".to_owned(), "write refused".to_owned());
    assert_eq!(
        transport
            .send_frame(&[DH_MSG_HELLO, 0, 0, 0], 2)
            .unwrap_err(),
        "report write failed: write refused"
    );
    assert!(transport.take_events().iter().any(|event| {
        matches!(event, HidEvent::TransportFailed(reason) if reason.contains("write refused"))
    }));

    state
        .lock()
        .unwrap()
        .reads
        .entry("normal-0".to_owned())
        .or_default()
        .push_back(Vec::new());
    assert!(transport.pump_reads(8).is_empty());
    state
        .lock()
        .unwrap()
        .fail_read
        .insert("normal-0".to_owned(), "read refused".to_owned());
    assert_eq!(
        transport.pump_reads(8),
        vec![HidEvent::TransportFailed("read refused".to_owned())]
    );

    let (_, short_backend) = backend(vec![
        HidInterface {
            output_report_bytes: 64,
            ..interface("short-0", "short", NORMAL_USAGE)
        },
        interface("short-1", "short", NORMAL_USAGE + 1),
    ]);
    let mut short = HidTransport::new(Box::new(short_backend));
    short.start();
    short.acquire();
    assert!(
        short
            .send_frame(&[DH_MSG_HELLO, 0, 0, 0], 2)
            .unwrap_err()
            .contains("too small")
    );
}
