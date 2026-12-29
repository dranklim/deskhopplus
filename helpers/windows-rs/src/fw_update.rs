// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! End-to-end joining for the firmware push, configuration transport, and
//! post-reboot version verification.

use crate::config_service::{Answer, ConfigService};
use crate::fw_push::{FrameKind, FwPush, FwVerdict, Phase, fw_verdict};

pub const FIRMWARE_VERSION_FIELD: u8 = 78;
pub const QUICK_RESTART_MS: u32 = 8_000;
pub const VERSION_WAIT_MS: u32 = 30_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FirmwareUpdateEvent {
    Progress {
        sent: u32,
        total: u32,
    },
    Written {
        expected_version: Option<u16>,
    },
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
    ) -> Result<Vec<FirmwareUpdateEvent>, String> {
        if matches!(
            self.push.phase(),
            Phase::Beginning | Phase::Sending | Phase::Finishing | Phase::Rebooting
        ) {
            return Err("a firmware push is already running".to_owned());
        }

        self.push.load(uf2)?;
        self.request_cookie = 0;
        self.version_cookie = 0;
        self.awaiting_board = false;
        self.board_went_down = false;
        self.finished_at = 0;
        self.expected_version = 0;
        self.expected_known = false;
        self.push.begin();

        let mut events = Vec::new();
        self.pump(now_ms, config, &mut events);
        if self.push.phase() == Phase::Failed {
            Err(self.push.failure().to_owned())
        } else {
            Ok(events)
        }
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

    pub fn session_changed(
        &mut self,
        live: bool,
        now_ms: u32,
        config: &mut ConfigService<'_>,
    ) -> Vec<FirmwareUpdateEvent> {
        let mut events = Vec::new();
        if !live {
            if self.push.phase() == Phase::Rebooting {
                self.board_went_down = true;
            } else if !matches!(self.push.phase(), Phase::Idle | Phase::Failed) {
                self.fail("the session ended partway through", &mut events);
            }
            return events;
        }

        if self.push.phase() == Phase::Rebooting && self.awaiting_board {
            self.ask_version(now_ms, config);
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
            self.ask_version(now_ms, config);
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
        if frame.kind == FrameKind::None {
            return;
        }
        self.frame_length = frame.length;
        self.request_cookie = match frame.kind {
            FrameKind::Begin => config.image_begin(frame.length, now_ms),
            FrameKind::Data => config.image_data(
                frame.offset,
                &self.push.image()[frame.offset as usize..(frame.offset + frame.length) as usize],
                now_ms,
            ),
            FrameKind::Finish => config.image_finish(now_ms),
            FrameKind::None => 0,
        };
        if self.request_cookie == 0 {
            let frame = match frame.kind {
                FrameKind::Begin => "begin",
                FrameKind::Data => "page",
                FrameKind::Finish => "finish",
                FrameKind::None => unreachable!(),
            };
            self.fail(&format!("the firmware {frame} could not be sent"), events);
        }
    }

    fn ask_version(&mut self, now_ms: u32, config: &mut ConfigService<'_>) {
        if self.version_cookie != 0 || config.busy() {
            return;
        }
        self.version_cookie = config.read(FIRMWARE_VERSION_FIELD, now_ms);
    }

    fn fail(&mut self, why: &str, events: &mut Vec<FirmwareUpdateEvent>) {
        if self.push.phase() != Phase::Failed {
            self.push.fail(why);
        }
        self.request_cookie = 0;
        self.version_cookie = 0;
        self.awaiting_board = false;
        events.push(FirmwareUpdateEvent::Failed(why.to_owned()));
    }
}
