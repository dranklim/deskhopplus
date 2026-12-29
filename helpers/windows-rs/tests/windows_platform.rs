// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

use std::time::{SystemTime, UNIX_EPOCH};

use deskhop_helper::autostart::AutostartPlatform;
use deskhop_helper::autostart_ladder::Mechanism;
use deskhop_helper::single_instance::InstanceLock;
use deskhop_helper::windows_adapters::NamedMutexLock;
use deskhop_helper::windows_autostart::WinAutostartPlatform;

fn unique_name(prefix: &str) -> String {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{prefix}-{}-{nonce}", std::process::id())
}

#[test]
fn the_named_mutex_rejects_a_second_holder_and_releases_cleanly() {
    let name = format!("Local\\{}", unique_name("deskhopplus-helper-test"));
    let mut first = NamedMutexLock::default();
    let mut second = NamedMutexLock::default();

    assert_eq!(first.try_acquire(&name), Ok(true));
    assert_eq!(second.try_acquire(&name), Ok(false));

    first.release();
    assert_eq!(second.try_acquire(&name), Ok(true));
    second.release();
}

#[test]
fn the_run_key_adapter_writes_reads_and_removes_its_value() {
    let entry = unique_name("deskhopplus-helper-test");
    let executable = std::env::current_exe()
        .expect("the test executable has a path")
        .to_string_lossy()
        .into_owned();
    let mut platform = WinAutostartPlatform::with_entry_name(&entry);
    platform.remove(Mechanism::RunKey);

    assert!(platform.write(Mechanism::RunKey, &executable));
    assert!(platform.reads_back(Mechanism::RunKey, &executable));

    platform.remove(Mechanism::RunKey);
    assert!(!platform.reads_back(Mechanism::RunKey, &executable));
}
