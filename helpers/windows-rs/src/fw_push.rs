// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use crate::core;
use crate::fw_image::{FW_IMAGE_PAGE, fw_image_load, fw_image_version};

pub const FW_PUSH_FRAME_BYTES: u32 =
    ((core::DH_FRAME_MAX_PAYLOAD - core::DH_CFG_IMAGE_DATA_HEAD_SIZE) as u32 / FW_IMAGE_PAGE)
        * FW_IMAGE_PAGE;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FrameKind {
    #[default]
    None,
    Begin,
    Data,
    Finish,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Frame {
    pub kind: FrameKind,
    pub offset: u32,
    pub length: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Phase {
    #[default]
    Idle,
    Beginning,
    Sending,
    Finishing,
    Rebooting,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FwVerdict {
    NotAnswered,
    Updated,
    UpdatedUnnamed,
    DidNotTake,
}

#[derive(Debug, Default)]
pub struct FwPush {
    image: Vec<u8>,
    has_version: bool,
    version: u16,
    phase: Phase,
    sent: u32,
    finish_offered: bool,
    failure: String,
}

impl FwPush {
    pub const FRAME_BYTES: u32 = FW_PUSH_FRAME_BYTES;

    pub fn load(&mut self, uf2: &[u8]) -> Result<(), String> {
        let image = fw_image_load(uf2)?;
        let stated = fw_image_version(&image);
        self.image = image;
        self.has_version = stated.found;
        self.version = stated.version;
        self.phase = Phase::Idle;
        self.sent = 0;
        self.finish_offered = false;
        self.failure.clear();
        Ok(())
    }

    pub fn begin(&mut self) {
        if self.image.is_empty() {
            self.fail("no image to push");
            return;
        }
        self.phase = Phase::Beginning;
        self.sent = 0;
        self.finish_offered = false;
        self.failure.clear();
    }

    pub fn next_frame(&mut self) -> Frame {
        if self.image.is_empty() {
            return Frame::default();
        }
        let total = self.total();
        match self.phase {
            Phase::Beginning => Frame {
                kind: FrameKind::Begin,
                offset: 0,
                length: total,
            },
            Phase::Sending => {
                if self.sent < total {
                    return Frame {
                        kind: FrameKind::Data,
                        offset: self.sent,
                        length: Self::FRAME_BYTES.min(total - self.sent),
                    };
                }
                self.phase = Phase::Finishing;
                self.finish_offered = false;
                self.next_finish()
            }
            Phase::Finishing => self.next_finish(),
            _ => Frame::default(),
        }
    }

    pub fn answered(&mut self, length: u32, offset: u32, status: u8) -> bool {
        if self.phase == Phase::Idle || self.phase == Phase::Rebooting {
            return self.phase == Phase::Rebooting;
        }
        if status != 0 {
            let frame = match self.phase {
                Phase::Beginning => "the begin",
                Phase::Sending => "a page",
                _ => "the finish",
            };
            self.fail(&format!("the board refused {frame} (status {status})"));
            return false;
        }

        let total = self.total();
        if self.phase == Phase::Beginning {
            if offset != 0 {
                self.fail(&format!(
                    "the board says it stands at {offset} right after taking the size of the image"
                ));
                return false;
            }
            self.phase = Phase::Sending;
            return true;
        }
        if self.phase == Phase::Sending {
            let expected = self.sent.wrapping_add(length);
            if offset != expected {
                self.fail(&format!(
                    "the board is at {offset} after the frame for {} of {length} bytes; expected {expected}",
                    self.sent
                ));
                return false;
            }
            self.sent = offset;
            if self.sent >= total {
                self.phase = Phase::Finishing;
            }
            return true;
        }
        if offset != total {
            self.fail(&format!(
                "the board is at {offset} of {total} after the finish said the image was written"
            ));
            return false;
        }
        self.phase = Phase::Rebooting;
        true
    }

    pub fn fail(&mut self, why: &str) {
        self.phase = Phase::Failed;
        self.failure = why.to_owned();
        self.sent = 0;
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn sent(&self) -> u32 {
        self.sent
    }

    pub fn total(&self) -> u32 {
        self.image.len() as u32
    }

    pub fn percent(&self) -> u32 {
        if self.phase == Phase::Rebooting {
            return 100;
        }
        let total = self.total();
        self.sent
            .saturating_mul(100)
            .checked_div(total)
            .unwrap_or(0)
    }

    pub fn has_version(&self) -> bool {
        self.has_version
    }

    pub fn version(&self) -> u16 {
        self.version
    }

    pub fn failure(&self) -> &str {
        &self.failure
    }

    pub fn image(&self) -> &[u8] {
        &self.image
    }

    fn next_finish(&mut self) -> Frame {
        if self.finish_offered {
            return Frame::default();
        }
        self.finish_offered = true;
        Frame {
            kind: FrameKind::Finish,
            offset: 0,
            length: 0,
        }
    }
}

pub fn fw_verdict(
    board_answered: bool,
    reported: u16,
    expected_known: bool,
    expected: u16,
) -> FwVerdict {
    if !board_answered {
        FwVerdict::NotAnswered
    } else if !expected_known {
        FwVerdict::UpdatedUnnamed
    } else if reported == expected {
        FwVerdict::Updated
    } else {
        FwVerdict::DidNotTake
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sending_push_at_the_end_of_its_image_offers_finish_instead_of_empty_data() {
        let mut push = FwPush {
            image: vec![1, 2, 3, 4],
            phase: Phase::Sending,
            sent: 4,
            ..FwPush::default()
        };

        let frame = push.next_frame();

        assert_eq!(frame.kind, FrameKind::Finish);
        assert_eq!(frame.offset, 0);
        assert_eq!(frame.length, 0);
        assert_eq!(push.phase(), Phase::Finishing);
        assert_eq!(push.next_frame().kind, FrameKind::None);
    }
}
