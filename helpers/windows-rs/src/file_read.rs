// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Lazy file reads at the length that was offered.

use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileReadOutcome {
    Read,
    Shrank,
    OpenFailed,
    ReadFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileReadResult {
    pub outcome: FileReadOutcome,
    pub size_now: u64,
    pub error: Option<i32>,
}

pub fn read_offered(path: &Path, offered: u64, out: &mut Vec<u8>) -> FileReadResult {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) => {
            return FileReadResult {
                outcome: FileReadOutcome::OpenFailed,
                size_now: 0,
                error: error.raw_os_error(),
            };
        }
    };

    let size_now = match file.metadata() {
        Ok(metadata) => metadata.len(),
        Err(error) => {
            return FileReadResult {
                outcome: FileReadOutcome::ReadFailed,
                size_now: 0,
                error: error.raw_os_error(),
            };
        }
    };
    let original_len = out.len();
    let Ok(offered) = usize::try_from(offered) else {
        return FileReadResult {
            outcome: FileReadOutcome::ReadFailed,
            size_now,
            error: None,
        };
    };
    let Some(new_len) = original_len.checked_add(offered) else {
        return FileReadResult {
            outcome: FileReadOutcome::ReadFailed,
            size_now,
            error: None,
        };
    };

    out.resize(new_len, 0);
    let mut at = original_len;
    while at < new_len {
        match file.read(&mut out[at..new_len]) {
            Ok(0) => {
                out.truncate(original_len);
                return FileReadResult {
                    outcome: FileReadOutcome::Shrank,
                    size_now,
                    error: None,
                };
            }
            Ok(read) => at += read,
            Err(error) => {
                out.truncate(original_len);
                return FileReadResult {
                    outcome: FileReadOutcome::ReadFailed,
                    size_now,
                    error: error.raw_os_error(),
                };
            }
        }
    }

    FileReadResult {
        outcome: FileReadOutcome::Read,
        size_now,
        error: None,
    }
}
