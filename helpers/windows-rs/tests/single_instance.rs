// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::single_instance::{Acquire, InstanceLock, SingleInstance};

#[derive(Default)]
struct FakeLock {
    held: bool,
    name: String,
}

impl InstanceLock for FakeLock {
    fn try_acquire(&mut self, name: &str) -> Result<bool, String> {
        self.name = name.to_owned();
        if self.held {
            return Ok(false);
        }
        self.held = true;
        Ok(true)
    }

    fn release(&mut self) {
        self.held = false;
    }
}

#[test]
fn only_one_helper_can_hold_the_session_instance() {
    let lock = FakeLock::default();
    let mut first = SingleInstance::new(Box::new(lock));

    assert_eq!(first.acquire(), Acquire::Acquired);
    assert_eq!(first.acquire(), Acquire::AlreadyRunning);

    first.release();
    assert_eq!(first.acquire(), Acquire::Acquired);
}
