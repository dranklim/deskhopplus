// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use deskhop_helper::autostart::Autostart;
use deskhop_helper::autostart_ladder::{Mechanism, Record};

#[derive(Default)]
struct FakePlatform {
    exe: String,
    launched: bool,
    refuses: BTreeSet<Mechanism>,
    fails_readback: BTreeSet<Mechanism>,
    registered: BTreeSet<Mechanism>,
    removed: Vec<Mechanism>,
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
