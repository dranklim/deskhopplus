// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Machine-local debug-log preference and startup trim policy.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const TRIM_BYTES: u64 = 5 * 1024 * 1024;

pub fn marker(directory: &Path) -> PathBuf {
    directory.join("debug-logging")
}

pub fn is_on(directory: &Path) -> bool {
    marker(directory).exists()
}

pub fn set(directory: &Path, on: bool) -> bool {
    if on {
        File::create(marker(directory)).is_ok()
    } else {
        match fs::remove_file(marker(directory)) {
            Ok(()) => true,
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogStart {
    DoNotOpen,
    Empty,
    Append,
}

pub fn at_start(on: bool, size: u64) -> LogStart {
    if !on {
        LogStart::DoNotOpen
    } else if size > TRIM_BYTES {
        LogStart::Empty
    } else {
        LogStart::Append
    }
}

pub struct DebugLog {
    directory: PathBuf,
    path: PathBuf,
    enabled: bool,
    file: Option<File>,
}

impl DebugLog {
    pub fn start(directory: &Path, enabled: bool) -> Self {
        let path = directory.join("helper.log");
        let size = fs::metadata(&path).map_or(0, |metadata| metadata.len());
        let mut log = Self {
            directory: directory.to_path_buf(),
            path,
            enabled,
            file: None,
        };
        match at_start(enabled, size) {
            LogStart::DoNotOpen => {}
            LogStart::Empty => {
                log.file = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(&log.path)
                    .ok()
            }
            LogStart::Append => {
                log.file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&log.path)
                    .ok()
            }
        }
        log
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn write(&mut self, now_ms: u32, message: &str) {
        if !self.enabled {
            return;
        }
        if self.file.is_none() {
            self.file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .ok();
        }
        if let Some(file) = self.file.as_mut() {
            let _ = writeln!(file, "[{now_ms}ms] {message}");
            let _ = file.flush();
        }
        self.write_diagnostic(&format!("[{now_ms}ms] {message}\n"));
    }

    pub fn write_diagnostic(&self, message: &str) -> bool {
        if !self.enabled {
            return false;
        }
        #[cfg(not(windows))]
        let _ = message;
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringA(
                message.as_ptr().cast(),
            );
        }
        true
    }

    pub fn set(&mut self, on: bool) -> bool {
        let saved = set(&self.directory, on);
        if on {
            if self.file.is_none() {
                self.file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)
                    .ok();
            }
            self.enabled = true;
        } else {
            self.file = None;
            self.enabled = false;
        }
        saved
    }
}
