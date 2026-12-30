// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! USB vendor-HID discovery and the all-or-none channel transport.

use std::collections::VecDeque;

use crate::core;

pub const CHANNEL_COUNT: usize = 2;
const STREAM_BYTES: usize = core::DH_REPORT_STREAM_SIZE;
const REPORT_BYTES: usize = core::DH_REPORT_SIZE;
pub const INPUT_BUFFER_LIMIT: usize = 512;
const WRITE_TIMEOUT_MS: u32 = 250;

pub fn channel_vendor_id() -> u16 {
    core::channel_vendor_id()
}

pub fn channel_product_id() -> u16 {
    core::channel_product_id()
}

pub fn channel_usage_page() -> u16 {
    core::channel_usage_page()
}

pub fn channel_usage() -> u16 {
    core::channel_usage()
}

pub fn channel_config_api_usage() -> u16 {
    core::channel_config_api_usage()
}

pub fn channel_config_usage() -> u16 {
    core::channel_config_usage()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Collection {
    None,
    NormalChannel,
    ConfigApi,
    ConfigChannel,
}

pub fn classify_collection(
    vendor_id: u16,
    product_id: u16,
    usage_page: u16,
    usage: u16,
) -> Collection {
    if vendor_id != channel_vendor_id()
        || product_id != channel_product_id()
        || usage_page != channel_usage_page()
    {
        return Collection::None;
    }
    let normal = channel_usage();
    if (normal..normal + CHANNEL_COUNT as u16).contains(&usage) {
        Collection::NormalChannel
    } else if usage == channel_config_api_usage() {
        Collection::ConfigApi
    } else if usage == channel_config_usage() {
        Collection::ConfigChannel
    } else {
        Collection::None
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceMode {
    None,
    Normal,
    Config,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Discovery {
    pub mode: DeviceMode,
    pub appeared: bool,
    pub disappeared: bool,
}

pub fn discover(
    previous: DeviceMode,
    normal_channels: usize,
    config_channels: usize,
    config_api_nodes: usize,
    channel_added: bool,
) -> Discovery {
    let mode = if normal_channels != 0 && config_channels != 0 {
        previous
    } else if config_channels != 0 {
        DeviceMode::Config
    } else if normal_channels != 0 {
        DeviceMode::Normal
    } else if config_api_nodes != 0 {
        DeviceMode::Config
    } else {
        DeviceMode::None
    };
    Discovery {
        mode,
        appeared: mode != DeviceMode::None && (mode != previous || channel_added),
        disappeared: mode == DeviceMode::None && previous != DeviceMode::None,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HidInterface {
    pub path: String,
    pub serial: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub input_report_bytes: u16,
    pub output_report_bytes: u16,
}

pub trait HidChannel {
    /// Return one device report with Windows' leading report-ID byte already removed.
    fn poll_report(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, String>;

    /// Write one 64-byte logical report. The Windows adapter supplies report ID zero.
    fn write_report(&mut self, report: &[u8], timeout_ms: u32) -> Result<(), String>;

    /// A native event handle the platform loop can wait on, as an opaque value.
    fn wait_handle(&self) -> Option<usize> {
        None
    }

    fn take_open_warnings(&mut self) -> Vec<String> {
        Vec::new()
    }
}

pub trait HidBackend {
    fn enumerate(&mut self) -> Result<Vec<HidInterface>, String>;
    fn open(&mut self, interface: &HidInterface) -> Result<Box<dyn HidChannel>, String>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HidEvent {
    DeviceAppeared(DeviceMode),
    DeviceDisappeared,
    ChannelsAcquired(u8),
    AcquisitionRefused { acquired: u8, of: u8 },
    Received { channel: u8, report: Vec<u8> },
    TransportFailed(String),
    Log(String),
}

#[derive(Clone)]
struct Candidate {
    interface: HidInterface,
    index: u8,
}

struct OpenChannel {
    index: u8,
    handle: Box<dyn HidChannel>,
}

pub struct HidTransport {
    backend: Box<dyn HidBackend>,
    serial: Option<String>,
    mode: DeviceMode,
    candidates: Vec<Candidate>,
    channels: Vec<OpenChannel>,
    next_striped: u8,
    pending_events: VecDeque<HidEvent>,
}

impl HidTransport {
    pub fn new(backend: Box<dyn HidBackend>) -> Self {
        Self {
            backend,
            serial: None,
            mode: DeviceMode::None,
            candidates: Vec::new(),
            channels: Vec::new(),
            next_striped: 0,
            pending_events: VecDeque::new(),
        }
    }

    pub fn start(&mut self) -> Vec<HidEvent> {
        self.rescan()
    }

    pub fn stop(&mut self) {
        self.release();
        self.candidates.clear();
        self.serial = None;
        self.mode = DeviceMode::None;
    }

    pub fn mode(&self) -> DeviceMode {
        self.mode
    }

    pub fn has_device(&self) -> bool {
        !self.candidates.is_empty()
    }

    pub fn holding_channels(&self) -> bool {
        !self.channels.is_empty()
    }

    pub fn rescan(&mut self) -> Vec<HidEvent> {
        let mut events = Vec::new();
        let raw = match self.backend.enumerate() {
            Ok(raw) => raw,
            Err(error) => {
                events.push(HidEvent::Log(format!(
                    "could not enumerate HID interfaces: {error}"
                )));
                return events;
            }
        };

        let mut config_api_nodes = 0;
        let mut found = Vec::new();
        for interface in raw {
            match classify_collection(
                interface.vendor_id,
                interface.product_id,
                interface.usage_page,
                interface.usage,
            ) {
                Collection::NormalChannel => {
                    let index = (interface.usage - channel_usage()) as u8;
                    found.push(Candidate { interface, index });
                }
                Collection::ConfigChannel => found.push(Candidate {
                    interface,
                    index: 0,
                }),
                Collection::ConfigApi => config_api_nodes += 1,
                Collection::None => {}
            }
        }

        if self.serial.is_none() {
            self.serial = found
                .iter()
                .find(|candidate| !candidate.interface.serial.is_empty())
                .map(|candidate| candidate.interface.serial.clone());
        }
        if let Some(serial) = self.serial.as_deref() {
            found.retain(|candidate| {
                candidate.interface.serial.is_empty() || candidate.interface.serial == serial
            });
        }

        let normal_count = found
            .iter()
            .filter(|candidate| {
                classify_collection(
                    candidate.interface.vendor_id,
                    candidate.interface.product_id,
                    candidate.interface.usage_page,
                    candidate.interface.usage,
                ) == Collection::NormalChannel
            })
            .count();
        let config_count = found.len() - normal_count;
        let previous_mode = self.mode;
        let selected = discover(
            previous_mode,
            normal_count,
            config_count,
            config_api_nodes,
            false,
        )
        .mode;
        found.retain(|candidate| {
            let candidate_mode = classify_collection(
                candidate.interface.vendor_id,
                candidate.interface.product_id,
                candidate.interface.usage_page,
                candidate.interface.usage,
            );
            (selected == DeviceMode::Normal && candidate_mode == Collection::NormalChannel)
                || (selected == DeviceMode::Config && candidate_mode == Collection::ConfigChannel)
        });
        found.sort_by_key(|candidate| candidate.index);

        let changed = found.len() != self.candidates.len()
            || found.iter().enumerate().any(|(index, candidate)| {
                self.candidates
                    .get(index)
                    .is_none_or(|known| known.interface.path != candidate.interface.path)
            });
        let added = found.iter().any(|candidate| {
            self.candidates
                .iter()
                .all(|known| known.interface.path != candidate.interface.path)
        });
        let was_holding = self.holding_channels();
        if changed {
            self.release();
            self.candidates = found;
        }
        self.mode = selected;
        if changed && was_holding {
            events.push(HidEvent::TransportFailed("channel set changed".to_owned()));
        }
        let decision = discover(
            previous_mode,
            normal_count,
            config_count,
            config_api_nodes,
            added,
        );
        if decision.appeared {
            events.push(HidEvent::DeviceAppeared(decision.mode));
        }
        if decision.disappeared {
            events.push(HidEvent::Log("the device went away".to_owned()));
            self.serial = None;
            events.push(HidEvent::DeviceDisappeared);
        }
        if !decision.appeared
            && !decision.disappeared
            && self.has_device()
            && !self.holding_channels()
        {
            events.extend(self.acquire());
        }
        events
    }

    pub fn acquire(&mut self) -> Vec<HidEvent> {
        if self.candidates.is_empty() {
            return Vec::new();
        }
        let of = self.candidates.len().min(u8::MAX as usize) as u8;
        for (expected, candidate) in self.candidates.iter().enumerate() {
            if usize::from(candidate.index) != expected {
                self.release();
                return vec![HidEvent::AcquisitionRefused { acquired: 0, of }];
            }
        }
        if self.channels.len() == self.candidates.len() {
            return Vec::new();
        }

        self.release();
        let mut events = Vec::new();
        let mut acquired = 0u8;
        for candidate in &self.candidates {
            match self.backend.open(&candidate.interface) {
                Ok(mut handle) => {
                    events.extend(handle.take_open_warnings().into_iter().map(HidEvent::Log));
                    self.channels.push(OpenChannel {
                        index: candidate.index,
                        handle,
                    });
                    acquired = acquired.saturating_add(1);
                }
                Err(error) => {
                    events.push(HidEvent::Log(error));
                    self.release();
                    events.push(HidEvent::AcquisitionRefused { acquired, of });
                    return events;
                }
            }
        }
        events.push(HidEvent::Log(format!(
            "holding {acquired} channel(s) exclusively"
        )));
        events.push(HidEvent::ChannelsAcquired(acquired));
        events
    }

    pub fn release(&mut self) {
        self.next_striped = 0;
        self.channels.clear();
    }

    pub fn take_events(&mut self) -> Vec<HidEvent> {
        self.pending_events.drain(..).collect()
    }

    pub fn send_frame(&mut self, frame: &[u8], count: u8) -> Result<(), String> {
        if frame.is_empty() {
            return Err("cannot send an empty frame".to_owned());
        }
        if count == 0
            || usize::from(count) > self.channels.len()
            || self.channels.len() != self.candidates.len()
        {
            return Err("the complete channel set is not held".to_owned());
        }
        let striped = core::msg_is_striped(frame[0]);
        let index = if striped {
            usize::from(self.next_striped) % usize::from(count)
        } else {
            0
        };
        let channel = &mut self.channels[index];
        let output_bytes = self.candidates[channel.index as usize]
            .interface
            .output_report_bytes;
        if output_bytes < (REPORT_BYTES + 1) as u16 {
            let reason = format!(
                "the channel declares a {output_bytes}-byte output report, too small for a {REPORT_BYTES}-byte report"
            );
            self.pending_events
                .push_back(HidEvent::TransportFailed(reason.clone()));
            return Err(reason);
        }

        let mut report = vec![core::frame_pad(); REPORT_BYTES];
        for (offset, part) in frame.chunks(STREAM_BYTES).enumerate() {
            report.fill(core::frame_pad());
            report[0] = if offset == 0 {
                core::report_frame_start()
            } else {
                core::report_frame_continues()
            };
            report[1..1 + part.len()].copy_from_slice(part);
            if let Err(error) = channel.handle.write_report(&report, WRITE_TIMEOUT_MS) {
                let reason = format!("report write failed: {error}");
                self.pending_events
                    .push_back(HidEvent::TransportFailed(reason.clone()));
                return Err(reason);
            }
        }
        if striped {
            self.next_striped = (self.next_striped + 1) % count;
        }
        Ok(())
    }

    pub fn pump_reads(&mut self, limit_per_channel: usize) -> Vec<HidEvent> {
        let limit = limit_per_channel.min(INPUT_BUFFER_LIMIT);
        let mut events = Vec::new();
        for channel in &mut self.channels {
            for _ in 0..limit {
                match channel.handle.poll_report(0) {
                    Ok(Some(report)) if !report.is_empty() => events.push(HidEvent::Received {
                        channel: channel.index,
                        report,
                    }),
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(error) => {
                        events.push(HidEvent::TransportFailed(error));
                        break;
                    }
                }
            }
        }
        events
    }

    pub fn wait_handles(&self) -> Vec<usize> {
        self.channels
            .iter()
            .filter_map(|channel| channel.handle.wait_handle())
            .collect()
    }
}
