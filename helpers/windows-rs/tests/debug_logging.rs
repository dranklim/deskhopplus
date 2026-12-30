// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::fs;
use std::path::PathBuf;

use deskhop_helper::debug_logging::{DebugLog, LogStart, TRIM_BYTES, at_start, is_on, set};

fn test_directory(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("deskhopplus-rs-{name}-{}", std::process::id()))
}

#[test]
fn an_enabled_log_can_be_read_while_the_helper_is_writing_and_off_stays_silent() {
    let directory = test_directory("debug-log-writer");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();

    let mut log = DebugLog::start(&directory, true);
    log.write(42, "first line");
    let path = directory.join("helper.log");
    assert_eq!(fs::read_to_string(&path).unwrap(), "[42ms] first line\n");

    log.write(43, "second line");
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .ends_with("[43ms] second line\n")
    );
    assert!(log.write_diagnostic("debugger channel"));

    log.write(44, "kept after turn-off");
    assert!(log.set(false));
    log.write(45, "not written");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "[42ms] first line\n[43ms] second line\n[44ms] kept after turn-off\n"
    );

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn the_marker_round_trips_and_the_log_is_trimmed_only_when_enabled() {
    let directory = test_directory("debug-logging");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();

    assert!(!is_on(&directory));
    assert!(set(&directory, true));
    assert!(is_on(&directory));
    assert!(set(&directory, true));
    assert!(set(&directory, false));
    assert!(!is_on(&directory));
    assert!(set(&directory, false));

    assert_eq!(at_start(false, 0), LogStart::DoNotOpen);
    assert_eq!(at_start(false, TRIM_BYTES + 1), LogStart::DoNotOpen);
    assert_eq!(at_start(true, 0), LogStart::Append);
    assert_eq!(at_start(true, TRIM_BYTES), LogStart::Append);
    assert_eq!(at_start(true, TRIM_BYTES + 1), LogStart::Empty);

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_startup_trim_empties_the_existing_log_before_writing_new_lines() {
    let directory = test_directory("debug-log-trim-start");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("helper.log");
    fs::write(&path, vec![b'x'; TRIM_BYTES as usize + 1]).unwrap();

    let mut log = DebugLog::start(&directory, true);
    log.write(77, "after trim");

    assert_eq!(fs::read_to_string(&path).unwrap(), "[77ms] after trim\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn disabled_logging_can_be_enabled_later_and_an_unopenable_path_stays_silent() {
    let directory = test_directory("debug-log-toggle");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();

    let mut log = DebugLog::start(&directory, false);
    assert!(!log.enabled());
    assert!(!log.write_diagnostic("off"));
    log.write(1, "off");
    assert!(!directory.join("helper.log").exists());

    assert!(log.set(true));
    assert!(log.set(true));
    assert!(log.enabled());
    log.write(2, "on");
    assert_eq!(
        fs::read_to_string(directory.join("helper.log")).unwrap(),
        "[2ms] on\n"
    );

    let blocked = test_directory("debug-log-blocked");
    let _ = fs::remove_dir_all(&blocked);
    fs::create_dir_all(&blocked).unwrap();
    fs::create_dir(blocked.join("helper.log")).unwrap();
    let mut failed = DebugLog::start(&blocked, true);
    failed.write(3, "cannot open");
    assert!(failed.enabled());

    fs::remove_dir_all(&directory).unwrap();
    fs::remove_dir_all(&blocked).unwrap();
}

#[test]
fn marker_creation_reports_failure_but_absent_marker_removal_is_success() {
    let missing = test_directory("debug-log-marker-missing");
    let _ = fs::remove_dir_all(&missing);
    assert!(!set(&missing, true));
    assert!(set(&missing, false));
}
