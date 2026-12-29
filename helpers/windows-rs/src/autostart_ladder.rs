// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Platform-independent decisions for the three-rung autostart fallback.

pub const AUTOSTART_ARGUMENT: &str = "--autostart";

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum Mechanism {
    #[default]
    None = 0,
    LogonTask = 1,
    RunKey = 2,
    StartupFolder = 3,
}

pub fn name(mechanism: Mechanism) -> &'static str {
    match mechanism {
        Mechanism::LogonTask => "logon task",
        Mechanism::RunKey => "run-key entry",
        Mechanism::StartupFolder => "startup folder shortcut",
        Mechanism::None => "none",
    }
}

pub fn ladder() -> [Mechanism; 3] {
    [
        Mechanism::LogonTask,
        Mechanism::RunKey,
        Mechanism::StartupFolder,
    ]
}

pub fn next_attempt(refused: &[Mechanism]) -> Mechanism {
    ladder()
        .into_iter()
        .find(|rung| !refused.contains(rung))
        .unwrap_or(Mechanism::None)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Record {
    pub enabled: bool,
    pub mechanism: Mechanism,
    pub exe_path: String,
    pub confirmed: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Attempt {
    pub mechanism: Mechanism,
    pub registered: bool,
}

pub fn first_success(attempts: &[Attempt]) -> Mechanism {
    ladder()
        .into_iter()
        .find(|rung| {
            attempts
                .iter()
                .any(|attempt| attempt.mechanism == *rung && attempt.registered)
        })
        .unwrap_or(Mechanism::None)
}

pub fn after_enabling(attempts: &[Attempt], exe_path: &str) -> Record {
    let mechanism = first_success(attempts);
    Record {
        enabled: true,
        mechanism,
        exe_path: if mechanism == Mechanism::None {
            String::new()
        } else {
            exe_path.to_owned()
        },
        confirmed: false,
    }
}

pub fn note_launch(before: &Record, carried_autostart_argument: bool) -> Record {
    let mut record = before.clone();
    if carried_autostart_argument && record.mechanism != Mechanism::None {
        record.confirmed = true;
    }
    record
}

pub fn needs_rewrite(record: &Record, current_exe_path: &str) -> bool {
    record.enabled && record.mechanism != Mechanism::None && record.exe_path != current_exe_path
}

pub fn to_remove(record: &Record) -> Mechanism {
    record.mechanism
}

pub fn after_disabling() -> Record {
    Record::default()
}
