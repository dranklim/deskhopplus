// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Lazy file reads at the length that was offered.

use std::fs::{File, OpenOptions};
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

trait ReadableFile {
    fn metadata_len(&self) -> std::io::Result<u64>;
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize>;
}

impl ReadableFile for File {
    fn metadata_len(&self) -> std::io::Result<u64> {
        self.metadata().map(|metadata| metadata.len())
    }

    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        Read::read(self, buffer)
    }
}

pub fn read_offered(path: &Path, offered: u64, out: &mut Vec<u8>) -> FileReadResult {
    let file = match open_for_lazy_read(path) {
        Ok(file) => file,
        Err(error) => {
            return FileReadResult {
                outcome: FileReadOutcome::OpenFailed,
                size_now: 0,
                error: error.raw_os_error(),
            };
        }
    };
    read_opened(file, offered, out)
}

fn open_for_lazy_read(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    options.open(path)
}

fn read_opened(mut file: impl ReadableFile, offered: u64, out: &mut Vec<u8>) -> FileReadResult {
    let size_now = match file.metadata_len() {
        Ok(size) => size,
        Err(error) => {
            return FileReadResult {
                outcome: FileReadOutcome::ReadFailed,
                size_now: 0,
                error: error.raw_os_error(),
            };
        }
    };
    let original_len = out.len();
    let offered = usize::try_from(offered).ok();
    let Some(new_len) = offered.and_then(|length| original_len.checked_add(length)) else {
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

#[cfg(test)]
mod tests {
    use super::*;

    struct MetadataFailure;

    impl ReadableFile for MetadataFailure {
        fn metadata_len(&self) -> std::io::Result<u64> {
            Err(std::io::Error::from_raw_os_error(5))
        }

        fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
            unreachable!("metadata must be checked before reading")
        }
    }

    #[test]
    fn metadata_failure_preserves_the_output_and_reports_the_platform_error() {
        let mut out = b"prefix".to_vec();
        let result = read_opened(MetadataFailure, 16, &mut out);

        assert_eq!(result.outcome, FileReadOutcome::ReadFailed);
        assert_eq!(result.size_now, 0);
        assert_eq!(result.error, Some(5));
        assert_eq!(out, b"prefix");

        let mut file = MetadataFailure;
        let attempted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = file.read(&mut []);
        }));
        assert!(attempted.is_err());
    }

    #[test]
    fn read_failure_rolls_back_the_reserved_output_and_reports_the_platform_error() {
        struct ReadFailure;

        impl ReadableFile for ReadFailure {
            fn metadata_len(&self) -> std::io::Result<u64> {
                Ok(8)
            }

            fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::from_raw_os_error(19))
            }
        }

        let mut out = b"prefix".to_vec();
        let result = read_opened(ReadFailure, 8, &mut out);

        assert_eq!(result.outcome, FileReadOutcome::ReadFailed);
        assert_eq!(result.size_now, 8);
        assert_eq!(result.error, Some(19));
        assert_eq!(out, b"prefix");
    }
}
