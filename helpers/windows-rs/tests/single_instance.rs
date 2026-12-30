// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::single_instance::{Acquire, InstanceLock, SingleInstance};

#[derive(Default)]
struct FakeLock {
    held: bool,
    name: String,
    error: Option<String>,
}

impl InstanceLock for FakeLock {
    fn try_acquire(&mut self, name: &str) -> Result<bool, String> {
        self.name = name.to_owned();
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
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

#[test]
fn an_operating_system_refusal_is_reported_verbatim_and_never_owns_the_lock() {
    let mut instance = SingleInstance::new(Box::new(FakeLock {
        error: Some("named mutex unavailable".to_owned()),
        ..FakeLock::default()
    }));
    assert_eq!(
        instance.acquire(),
        Acquire::Failed("named mutex unavailable".to_owned())
    );
    instance.release();
}
