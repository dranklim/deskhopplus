// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use deskhop_helper::file_read::{FileReadOutcome, read_offered};

static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

fn temporary_file(bytes: &[u8]) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "deskhopplus-rust-read-{}-{}.tmp",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&path, bytes).expect("temporary file");
    path
}

#[test]
fn a_grown_file_is_read_only_to_its_offered_length() {
    let offered = b"first sixteen by";
    let mut grown = offered.to_vec();
    grown.extend_from_slice(b"tes and then some more");
    let path = temporary_file(&grown);
    let mut out = b"prefix".to_vec();

    let result = read_offered(&path, offered.len() as u64, &mut out);

    assert_eq!(result.outcome, FileReadOutcome::Read);
    assert_eq!(result.size_now, 38);
    assert_eq!(&out[..6], b"prefix");
    assert_eq!(&out[6..], offered);
    let _ = fs::remove_file(path);
}

#[test]
fn a_shrunk_file_fails_without_appending_partial_bytes() {
    let path = temporary_file(b"short");
    let mut out = b"prefix".to_vec();

    let result = read_offered(&path, 16, &mut out);

    assert_eq!(result.outcome, FileReadOutcome::Shrank);
    assert_eq!(result.size_now, 5);
    assert_eq!(result.error, None);
    assert_eq!(out, b"prefix");
    let _ = fs::remove_file(path);
}

#[test]
fn a_missing_file_fails_at_open_with_the_platform_error() {
    let path = temporary_file(b"");
    fs::remove_file(&path).expect("remove fixture");
    let mut out = Vec::new();

    let result = read_offered(&path, 16, &mut out);

    assert_eq!(result.outcome, FileReadOutcome::OpenFailed);
    assert!(result.error.is_some());
    assert!(out.is_empty());
}

#[test]
fn a_file_held_open_for_writing_can_still_be_read() {
    let offered = b"first sixteen by";
    let path = temporary_file(offered);
    let writer = OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open live writer");
    let mut out = Vec::new();

    let result = read_offered(&path, offered.len() as u64, &mut out);

    assert_eq!(result.outcome, FileReadOutcome::Read);
    assert_eq!(out, offered);
    drop(writer);
    let _ = fs::remove_file(path);
}

#[cfg(windows)]
#[test]
fn a_live_writer_that_only_shares_reads_can_still_be_read() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let offered = b"first sixteen by";
    let path = temporary_file(offered);
    let writer = OpenOptions::new()
        .append(true)
        .share_mode(FILE_SHARE_READ)
        .open(&path)
        .expect("open live writer");
    let mut out = Vec::new();

    let result = read_offered(&path, offered.len() as u64, &mut out);

    assert_eq!(result.outcome, FileReadOutcome::Read);
    assert_eq!(out, offered);
    drop(writer);
    let _ = fs::remove_file(path);
}

#[test]
fn an_empty_file_is_a_successful_zero_length_read() {
    let path = temporary_file(b"");
    let mut out = Vec::new();

    let result = read_offered(&path, 0, &mut out);

    assert_eq!(result.outcome, FileReadOutcome::Read);
    assert_eq!(result.size_now, 0);
    assert!(out.is_empty());
    let _ = fs::remove_file(path);
}

#[test]
fn an_unrepresentable_output_length_fails_before_allocating_or_modifying_the_buffer() {
    let path = temporary_file(b"one byte");
    let mut out = b"prefix".to_vec();

    let result = read_offered(&path, u64::MAX, &mut out);

    assert_eq!(result.outcome, FileReadOutcome::ReadFailed);
    assert_eq!(result.size_now, 8);
    assert_eq!(result.error, None);
    assert_eq!(out, b"prefix");
    let _ = fs::remove_file(path);
}

#[cfg(unix)]
#[test]
fn an_os_read_failure_discards_the_reserved_bytes() {
    let directory = temporary_file(b"");
    fs::remove_file(&directory).unwrap();
    fs::create_dir(&directory).unwrap();
    let mut out = b"prefix".to_vec();

    let result = read_offered(&directory, 1, &mut out);

    assert_eq!(result.outcome, FileReadOutcome::ReadFailed);
    assert_eq!(result.error, Some(21));
    assert_eq!(out, b"prefix");
    fs::remove_dir(directory).unwrap();
}
