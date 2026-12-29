// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Session-local single-instance policy.

pub const INSTANCE_NAME: &str = "Local\\deskhopplus-helper";

pub trait InstanceLock {
    fn try_acquire(&mut self, name: &str) -> Result<bool, String>;
    fn release(&mut self);
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Acquire {
    Acquired,
    AlreadyRunning,
    Failed(String),
}

pub struct SingleInstance {
    lock: Box<dyn InstanceLock>,
    owned: bool,
}

impl SingleInstance {
    pub fn new(lock: Box<dyn InstanceLock>) -> Self {
        Self { lock, owned: false }
    }

    pub fn acquire(&mut self) -> Acquire {
        match self.lock.try_acquire(INSTANCE_NAME) {
            Ok(true) => {
                self.owned = true;
                Acquire::Acquired
            }
            Ok(false) => Acquire::AlreadyRunning,
            Err(detail) => Acquire::Failed(detail),
        }
    }

    pub fn release(&mut self) {
        if self.owned {
            self.lock.release();
            self.owned = false;
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        self.release();
    }
}
