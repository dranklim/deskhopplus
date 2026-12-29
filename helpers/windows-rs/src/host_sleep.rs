// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! HOST_SLEEP state derived from Windows power broadcasts.

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HostSleep {
    asleep: bool,
}

impl HostSleep {
    pub const SUSPEND: u32 = 0x4;
    pub const RESUME_SUSPEND: u32 = 0x7;

    pub fn power(&mut self, event: u32) -> Option<u8> {
        if event == Self::SUSPEND {
            self.asleep = true;
        } else if event == Self::RESUME_SUSPEND {
            self.asleep = false;
        } else {
            return None;
        }
        Some(u8::from(self.asleep))
    }

    pub fn session_started(&self) -> Option<u8> {
        (!self.asleep).then_some(0)
    }
}
