// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! End-to-end joining for the firmware push, configuration transport, and
//! post-reboot version verification.

use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

use crate::config_service::{Answer, ConfigService};
use crate::fw_image::fw_image_crc32;
use crate::fw_push::{FrameKind, FwPush, FwVerdict, Phase, fw_verdict};

pub const FIRMWARE_VERSION_FIELD: u8 = 78;
pub const QUICK_RESTART_MS: u32 = 8_000;
pub const VERSION_WAIT_MS: u32 = 30_000;
pub const FIRMWARE_MAX_BYTES: u64 = 4 * 1024 * 1024;

pub fn read_firmware_file(path: impl AsRef<Path>) -> Result<Vec<u8>, String> {
    let mut file = open_firmware_file(path.as_ref()).map_err(|error| {
        format!(
            "the file could not be opened (error {})",
            error.raw_os_error().unwrap_or(0)
        )
    })?;
    read_firmware_source(&mut file)
}

trait FirmwareSource {
    fn metadata_len(&mut self) -> io::Result<u64>;
    fn read_to_end(&mut self, output: &mut Vec<u8>) -> io::Result<usize>;
}

impl FirmwareSource for File {
    fn metadata_len(&mut self) -> io::Result<u64> {
        self.metadata().map(|metadata| metadata.len())
    }

    fn read_to_end(&mut self, output: &mut Vec<u8>) -> io::Result<usize> {
        Read::read_to_end(self, output)
    }
}

fn read_firmware_source(source: &mut impl FirmwareSource) -> Result<Vec<u8>, String> {
    let size = source
        .metadata_len()
        .map_err(|_| "the file could not be read".to_owned())?;
    if size == 0 || size > FIRMWARE_MAX_BYTES {
        return Err("the file could not be read".to_owned());
    }
    let mut bytes = Vec::with_capacity(size as usize);
    source
        .read_to_end(&mut bytes)
        .map_err(|_| "the file could not be read".to_owned())?;
    if bytes.len() as u64 != size {
        return Err("the file could not be read".to_owned());
    }
    Ok(bytes)
}

fn open_firmware_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

        options.share_mode(FILE_SHARE_READ);
    }
    options.open(path)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FirmwareUpdateEvent {
    Started {
        total: u32,
        crc32: u32,
        version: Option<u16>,
    },
    DataQueued {
        offset: u32,
        total: u32,
    },
    Progress {
        sent: u32,
        total: u32,
    },
    Written {
        expected_version: Option<u16>,
    },
    BoardWentDown,
    BoardReturned,
    VersionRequested,
    Finished {
        verdict: FwVerdict,
        reported: u16,
        expected_version: Option<u16>,
    },
    Failed(String),
    TimedOut,
}

#[derive(Debug, Default)]
pub struct FirmwareUpdate {
    push: FwPush,
    frame_length: u32,
    request_offset: u32,
    request_cookie: u32,
    version_cookie: u32,
    awaiting_board: bool,
    board_went_down: bool,
    finished_at: u32,
    expected_version: u16,
    expected_known: bool,
}

impl FirmwareUpdate {
    pub fn start(
        &mut self,
        uf2: &[u8],
        now_ms: u32,
        config: &mut ConfigService<'_>,
        session_live: bool,
    ) -> Result<Vec<FirmwareUpdateEvent>, String> {
        if matches!(
            self.push.phase(),
            Phase::Beginning | Phase::Sending | Phase::Finishing | Phase::Rebooting
        ) {
            return Err("a firmware push is already running".to_owned());
        }

        self.push.load(uf2)?;
        self.request_offset = 0;
        self.request_cookie = 0;
        self.version_cookie = 0;
        self.awaiting_board = false;
        self.board_went_down = false;
        self.finished_at = 0;
        self.expected_version = 0;
        self.expected_known = false;

        if !session_live {
            let why = "the helper has no session with the board";
            self.push.fail(why);
            return Err(why.to_owned());
        }

        let mut events = vec![FirmwareUpdateEvent::Started {
            total: self.push.total(),
            crc32: fw_image_crc32(self.push.image()),
            version: self.push.has_version().then(|| self.push.version()),
        }];
        self.push.begin();
        self.pump(now_ms, config, &mut events);
        Ok(events)
    }

    pub fn answer(
        &mut self,
        cookie: u32,
        answer: Answer,
        now_ms: u32,
        config: &mut ConfigService<'_>,
    ) -> Vec<FirmwareUpdateEvent> {
        if cookie == 0 {
            return Vec::new();
        }

        let mut events = Vec::new();
        if cookie == self.request_cookie {
            self.request_cookie = 0;
            let accepted = self.push.answered(
                self.frame_length,
                ConfigService::image_offset_of(&answer),
                answer.status,
            );
            if !accepted {
                let failure = self.push.failure().to_owned();
                self.fail(&failure, &mut events);
                return events;
            }

            events.push(FirmwareUpdateEvent::Progress {
                sent: self.push.sent(),
                total: self.push.total(),
            });
            if self.push.phase() == Phase::Rebooting {
                self.finished_at = now_ms;
                self.awaiting_board = true;
                self.board_went_down = false;
                self.expected_version = self.push.version();
                self.expected_known = self.push.has_version();
                events.push(FirmwareUpdateEvent::Written {
                    expected_version: self.expected_known.then_some(self.expected_version),
                });
            } else {
                self.pump(now_ms, config, &mut events);
            }
            return events;
        }

        if cookie == self.version_cookie {
            self.version_cookie = 0;
            let reported = u16::from_le_bytes([answer.value[0], answer.value[1]]);
            let expected_version = self.expected_known.then_some(self.expected_version);
            let verdict = fw_verdict(
                answer.ok,
                reported,
                self.expected_known,
                self.expected_version,
            );
            self.push = FwPush::default();
            self.awaiting_board = false;
            self.board_went_down = false;
            events.push(FirmwareUpdateEvent::Finished {
                verdict,
                reported,
                expected_version,
            });
        }
        events
    }

    pub fn request_refused(&mut self, cookie: u32) -> Vec<FirmwareUpdateEvent> {
        let mut events = Vec::new();
        if cookie == 0 {
            return events;
        }
        if cookie == self.version_cookie {
            self.version_cookie = 0;
            return events;
        }
        if cookie == self.request_cookie {
            self.fail(
                &format!(
                    "the frame for offset {} could not be sent",
                    self.request_offset
                ),
                &mut events,
            );
        }
        events
    }

    pub fn session_changed(
        &mut self,
        live: bool,
        now_ms: u32,
        config: &mut ConfigService<'_>,
    ) -> Vec<FirmwareUpdateEvent> {
        let mut events = Vec::new();
        if !live {
            if self.push.phase() == Phase::Rebooting {
                if !self.board_went_down {
                    self.board_went_down = true;
                    events.push(FirmwareUpdateEvent::BoardWentDown);
                }
            } else if !matches!(self.push.phase(), Phase::Idle | Phase::Failed) {
                self.fail("the session ended partway through", &mut events);
            }
            return events;
        }

        if self.push.phase() == Phase::Rebooting && self.awaiting_board {
            events.push(FirmwareUpdateEvent::BoardReturned);
            self.ask_version(now_ms, config, &mut events);
        }
        events
    }

    pub fn tick(
        &mut self,
        now_ms: u32,
        live: bool,
        config: &mut ConfigService<'_>,
    ) -> Vec<FirmwareUpdateEvent> {
        let mut events = Vec::new();
        if self.push.phase() != Phase::Rebooting || !self.awaiting_board {
            return events;
        }

        if live
            && self.version_cookie == 0
            && (self.board_went_down || now_ms.wrapping_sub(self.finished_at) > QUICK_RESTART_MS)
        {
            self.ask_version(now_ms, config, &mut events);
        }
        if self.version_cookie == 0 && now_ms.wrapping_sub(self.finished_at) > VERSION_WAIT_MS {
            self.push = FwPush::default();
            self.awaiting_board = false;
            self.board_went_down = false;
            events.push(FirmwareUpdateEvent::TimedOut);
        }
        events
    }

    pub fn phase(&self) -> Phase {
        self.push.phase()
    }

    pub fn request_cookie(&self) -> u32 {
        self.request_cookie
    }

    pub fn version_cookie(&self) -> u32 {
        self.version_cookie
    }

    fn pump(
        &mut self,
        now_ms: u32,
        config: &mut ConfigService<'_>,
        events: &mut Vec<FirmwareUpdateEvent>,
    ) {
        let frame = self.push.next_frame();
        self.frame_length = frame.length;
        self.request_offset = frame.offset;
        let cookie = match frame.kind {
            FrameKind::None => return,
            FrameKind::Begin => config.image_begin(frame.length, now_ms),
            FrameKind::Data => config.image_data(
                frame.offset,
                &self.push.image()[frame.offset as usize..(frame.offset + frame.length) as usize],
                now_ms,
            ),
            FrameKind::Finish => config.image_finish(now_ms),
        };
        self.request_cookie = cookie;
        if self.request_cookie == 0 {
            self.fail(
                &format!("the frame for offset {} could not be sent", frame.offset),
                events,
            );
            return;
        }
        if frame.kind == FrameKind::Data && (frame.offset / FwPush::FRAME_BYTES).is_multiple_of(8) {
            events.push(FirmwareUpdateEvent::DataQueued {
                offset: frame.offset,
                total: self.push.total(),
            });
        }
    }

    fn ask_version(
        &mut self,
        now_ms: u32,
        config: &mut ConfigService<'_>,
        events: &mut Vec<FirmwareUpdateEvent>,
    ) {
        if self.version_cookie != 0 || config.busy() {
            return;
        }
        self.version_cookie = config.read(FIRMWARE_VERSION_FIELD, now_ms);
        if self.version_cookie != 0 {
            events.push(FirmwareUpdateEvent::VersionRequested);
        }
    }

    fn fail(&mut self, why: &str, events: &mut Vec<FirmwareUpdateEvent>) {
        self.push.fail(why);
        self.request_cookie = 0;
        self.version_cookie = 0;
        self.awaiting_board = false;
        events.push(FirmwareUpdateEvent::Failed(why.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ScriptedSource {
        metadata: Result<u64, i32>,
        read: Result<usize, i32>,
    }

    impl FirmwareSource for ScriptedSource {
        fn metadata_len(&mut self) -> io::Result<u64> {
            self.metadata.map_err(io::Error::from_raw_os_error)
        }

        fn read_to_end(&mut self, output: &mut Vec<u8>) -> io::Result<usize> {
            let written = self.read.map_err(io::Error::from_raw_os_error)?;
            output.resize(written, 0);
            Ok(written)
        }
    }

    #[test]
    fn unreadable_sources_never_publish_a_partial_firmware_image() {
        for source in [
            ScriptedSource {
                metadata: Err(5),
                read: Ok(0),
            },
            ScriptedSource {
                metadata: Ok(4),
                read: Err(6),
            },
            ScriptedSource {
                metadata: Ok(4),
                read: Ok(2),
            },
        ] {
            let mut source = source;
            assert_eq!(
                read_firmware_source(&mut source).unwrap_err(),
                "the file could not be read"
            );
        }
    }

    #[test]
    fn an_idle_pump_returns_without_creating_config_work() {
        let mut config = ConfigService::new(|_, _| true, |_| {}, |_, _| {});
        let mut update = FirmwareUpdate::default();
        let mut events = Vec::new();

        update.pump(10, &mut config, &mut events);
        assert!(events.is_empty());
        assert_ne!(config.read(1, 11), 0);
        config.session_ended();
    }

    #[test]
    fn request_refusal_handles_current_version_unknown_and_image_requests() {
        let mut update = FirmwareUpdate::default();

        assert!(update.request_refused(0).is_empty());

        update.version_cookie = 7;
        assert!(update.request_refused(7).is_empty());
        assert_eq!(update.version_cookie, 0);

        assert!(update.request_refused(8).is_empty());

        update.request_cookie = 9;
        update.request_offset = 4096;
        let events = update.request_refused(9);
        assert_eq!(
            events,
            [FirmwareUpdateEvent::Failed(
                "the frame for offset 4096 could not be sent".to_owned()
            )]
        );
        assert_eq!(update.phase(), Phase::Failed);
        assert_eq!(update.request_cookie, 0);
    }
}
