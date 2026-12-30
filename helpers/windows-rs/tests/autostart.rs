// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use deskhop_helper::autostart::{Autostart, AutostartPlatform};
use deskhop_helper::autostart_ladder::{Mechanism, Record};

#[derive(Default)]
struct FakePlatform {
    exe: String,
    launched: bool,
    refuses: BTreeSet<Mechanism>,
    fails_readback: BTreeSet<Mechanism>,
    registered: BTreeSet<Mechanism>,
    removed: Vec<Mechanism>,
    logs: Vec<String>,
}

impl deskhop_helper::autostart::AutostartPlatform for FakePlatform {
    fn current_exe(&mut self) -> String {
        self.exe.clone()
    }

    fn launched_by_autostart(&mut self) -> bool {
        self.launched
    }

    fn write(&mut self, mechanism: Mechanism, _exe: &str) -> bool {
        !self.refuses.contains(&mechanism)
    }

    fn reads_back(&mut self, mechanism: Mechanism, _exe: &str) -> bool {
        !self.fails_readback.contains(&mechanism)
    }

    fn remove(&mut self, mechanism: Mechanism) {
        self.removed.push(mechanism);
        self.registered.remove(&mechanism);
    }

    fn log(&mut self, message: &str) {
        self.logs.push(message.to_owned());
    }
}

struct SilentPlatform;

impl AutostartPlatform for SilentPlatform {
    fn current_exe(&mut self) -> String {
        r"C:\tools\deskhop-helper.exe".to_owned()
    }

    fn launched_by_autostart(&mut self) -> bool {
        false
    }

    fn write(&mut self, _mechanism: Mechanism, _exe: &str) -> bool {
        false
    }

    fn reads_back(&mut self, _mechanism: Mechanism, _exe: &str) -> bool {
        false
    }

    fn remove(&mut self, _mechanism: Mechanism) {}
}

fn test_directory(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("deskhopplus-rs-{name}-{}", std::process::id()))
}

#[test]
fn the_controller_falls_through_rewrites_on_move_and_removes_only_its_rung() {
    let directory = test_directory("autostart");
    let _ = fs::remove_dir_all(&directory);
    let platform = FakePlatform {
        exe: r"C:\tools\deskhop-helper.exe".to_owned(),
        refuses: BTreeSet::from([Mechanism::LogonTask]),
        ..FakePlatform::default()
    };
    let mut autostart = Autostart::new(&directory, platform);
    autostart.start();
    assert_eq!(autostart.record(), &Record::default());

    autostart.enable();
    assert_eq!(autostart.record().mechanism, Mechanism::RunKey);
    assert_eq!(autostart.record().exe_path, r"C:\tools\deskhop-helper.exe");
    assert!(!autostart.record().confirmed);
    assert!(directory.join("autostart").exists());

    autostart.platform_mut().launched = true;
    autostart.start();
    assert!(autostart.record().confirmed);

    autostart.platform_mut().exe = r"C:\moved\deskhop-helper.exe".to_owned();
    autostart.start();
    assert_eq!(autostart.record().mechanism, Mechanism::RunKey);
    assert_eq!(autostart.record().exe_path, r"C:\moved\deskhop-helper.exe");
    assert!(!autostart.record().confirmed);

    autostart.disable();
    assert_eq!(autostart.record(), &Record::default());
    assert!(autostart.platform().removed.contains(&Mechanism::RunKey));

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn failed_rewrites_readbacks_and_exhausted_rungs_are_reported() {
    let directory = test_directory("autostart-failures");
    let _ = fs::remove_dir_all(&directory);

    let platform = FakePlatform {
        exe: r"C:\moved\deskhop-helper.exe".to_owned(),
        fails_readback: BTreeSet::from([Mechanism::LogonTask]),
        ..FakePlatform::default()
    };
    let mut autostart = Autostart::new(&directory, platform);
    autostart.enable();
    assert_eq!(autostart.record().mechanism, Mechanism::RunKey);

    autostart.platform_mut().exe = r"C:\moved-again\deskhop-helper.exe".to_owned();
    autostart.platform_mut().refuses = BTreeSet::from([Mechanism::RunKey]);
    autostart.start();
    assert_eq!(autostart.record().mechanism, Mechanism::StartupFolder);
    assert!(
        autostart
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("rewriting the run-key entry failed"))
    );

    let all_refused_directory = test_directory("autostart-all-refused");
    let _ = fs::remove_dir_all(&all_refused_directory);
    let all = BTreeSet::from([
        Mechanism::LogonTask,
        Mechanism::RunKey,
        Mechanism::StartupFolder,
    ]);
    let mut exhausted = Autostart::new(
        &all_refused_directory,
        FakePlatform {
            exe: r"C:\tools\deskhop-helper.exe".to_owned(),
            refuses: all.clone(),
            fails_readback: all,
            ..FakePlatform::default()
        },
    );
    exhausted.enable();
    assert_eq!(exhausted.record().mechanism, Mechanism::None);
    assert!(
        exhausted
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("every autostart mechanism was refused"))
    );

    let blocked = test_directory("autostart-record-file");
    let _ = fs::remove_dir_all(&blocked);
    fs::write(&blocked, b"file occupies the record path").unwrap();
    let mut unsaved = Autostart::new(&blocked, FakePlatform::default());
    unsaved.disable();
    assert!(
        unsaved
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("could not write the autostart record"))
    );

    let _ = fs::remove_file(blocked);
    fs::remove_dir_all(directory).unwrap();
    fs::remove_dir_all(all_refused_directory).unwrap();
}

#[test]
fn the_default_logger_is_safe_and_a_blocked_record_path_keeps_autostart_running() {
    let silent_directory = test_directory("autostart-silent");
    let _ = fs::remove_dir_all(&silent_directory);
    let mut silent = Autostart::new(&silent_directory, SilentPlatform);
    silent.enable();
    assert_eq!(silent.record().mechanism, Mechanism::None);
    fs::remove_dir_all(silent_directory).unwrap();

    let blocked = test_directory("autostart-record-directory");
    let _ = fs::remove_dir_all(&blocked);
    fs::create_dir_all(blocked.join("autostart")).unwrap();
    let mut autostart = Autostart::new(
        &blocked,
        FakePlatform {
            exe: r"C:\tools\deskhop-helper.exe".to_owned(),
            ..FakePlatform::default()
        },
    );
    autostart.enable();
    assert_eq!(autostart.record().mechanism, Mechanism::LogonTask);
    assert!(
        autostart
            .platform()
            .logs
            .iter()
            .any(|line| line.contains("could not write the autostart record"))
    );
    fs::remove_dir_all(blocked).unwrap();
}

#[test]
fn the_record_loader_accepts_every_known_mechanism_and_ignores_bad_lines() {
    let directory = test_directory("autostart-load");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("autostart"),
        "not-a-pair\nunknown=value\nenabled=1\nconfirmed=1\nmechanism=1\nexe=C:\\helper.exe\n",
    )
    .unwrap();
    let mut autostart = Autostart::new(
        &directory,
        FakePlatform {
            exe: r"C:\helper.exe".to_owned(),
            ..FakePlatform::default()
        },
    );
    autostart.start();
    assert!(autostart.record().enabled);
    assert!(autostart.record().confirmed);
    assert_eq!(autostart.record().mechanism, Mechanism::LogonTask);
    assert_eq!(autostart.record().exe_path, r"C:\helper.exe");

    for (value, expected) in [
        ("2", Mechanism::RunKey),
        ("3", Mechanism::StartupFolder),
        ("99", Mechanism::None),
    ] {
        fs::write(directory.join("autostart"), format!("mechanism={value}\n")).unwrap();
        autostart.start();
        assert_eq!(autostart.record().mechanism, expected);
    }
    fs::remove_dir_all(directory).unwrap();
}
