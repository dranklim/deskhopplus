// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::autostart_ladder::{
    Attempt, Mechanism, after_disabling, after_enabling, first_success, name, needs_rewrite,
    next_attempt, note_launch, to_remove,
};

const EXE: &str = r"C:\tools\deskhop-helper.exe";

fn refused(mechanism: Mechanism) -> Attempt {
    Attempt {
        mechanism,
        registered: false,
    }
}

fn took(mechanism: Mechanism) -> Attempt {
    Attempt {
        mechanism,
        registered: true,
    }
}

#[test]
fn the_ladder_uses_the_first_registered_and_only_removes_that_rung() {
    assert_eq!(next_attempt(&[]), Mechanism::LogonTask);
    assert_eq!(next_attempt(&[Mechanism::LogonTask]), Mechanism::RunKey);
    assert_eq!(
        next_attempt(&[Mechanism::LogonTask, Mechanism::RunKey]),
        Mechanism::StartupFolder
    );
    assert_eq!(
        next_attempt(&[
            Mechanism::LogonTask,
            Mechanism::RunKey,
            Mechanism::StartupFolder
        ]),
        Mechanism::None
    );

    assert_eq!(
        first_success(&[took(Mechanism::StartupFolder), took(Mechanism::LogonTask)]),
        Mechanism::LogonTask
    );
    assert_eq!(
        first_success(&[
            refused(Mechanism::LogonTask),
            refused(Mechanism::RunKey),
            refused(Mechanism::StartupFolder),
        ]),
        Mechanism::None
    );

    let exhausted = after_enabling(
        &[
            refused(Mechanism::LogonTask),
            refused(Mechanism::RunKey),
            refused(Mechanism::StartupFolder),
        ],
        EXE,
    );
    assert!(exhausted.enabled);
    assert_eq!(exhausted.mechanism, Mechanism::None);
    assert!(exhausted.exe_path.is_empty());

    let run_key = after_enabling(
        &[refused(Mechanism::LogonTask), took(Mechanism::RunKey)],
        EXE,
    );
    assert_eq!(to_remove(&run_key), Mechanism::RunKey);
    assert_eq!(after_disabling(), Default::default());
    assert_eq!(name(Mechanism::None), "none");
    assert_eq!(name(Mechanism::StartupFolder), "startup folder shortcut");
}

#[test]
fn only_the_autostart_argument_confirms_a_moved_executable_rewrites() {
    let mut record = after_enabling(&[took(Mechanism::LogonTask)], EXE);
    assert!(!record.confirmed);
    record = note_launch(&record, false);
    assert!(!record.confirmed);
    record = note_launch(&record, true);
    assert!(record.confirmed);

    let unregistered = deskhop_helper::autostart_ladder::Record {
        enabled: true,
        mechanism: Mechanism::None,
        ..Default::default()
    };
    assert!(!note_launch(&unregistered, true).confirmed);

    assert!(!needs_rewrite(&record, EXE));
    assert!(needs_rewrite(&record, r"C:\elsewhere\deskhop-helper.exe"));
    assert!(!needs_rewrite(&Default::default(), EXE));

    let reenabled = after_enabling(&[took(Mechanism::StartupFolder)], EXE);
    assert_eq!(reenabled.mechanism, Mechanism::StartupFolder);
    assert!(!reenabled.confirmed);
}
