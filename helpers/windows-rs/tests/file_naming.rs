// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::collections::BTreeSet;

use deskhop_helper::file_naming::unused_file_name;

#[test]
fn colliding_names_are_renamed_without_overwriting() {
    let mut used = BTreeSet::new();

    assert_eq!(unused_file_name("report.pdf", &mut used), "report.pdf");
    assert_eq!(unused_file_name("report.pdf", &mut used), "report-2.pdf");
    assert_eq!(unused_file_name("report.pdf", &mut used), "report-3.pdf");
    assert_eq!(unused_file_name("noext", &mut used), "noext");
    assert_eq!(unused_file_name("noext", &mut used), "noext-2");

    let mut hidden = BTreeSet::from([".gitignore".to_owned()]);
    assert_eq!(unused_file_name(".gitignore", &mut hidden), ".gitignore-2");
}

#[test]
fn windows_case_collisions_are_renamed_without_overwriting() {
    let mut used = BTreeSet::new();

    assert_eq!(unused_file_name("report.txt", &mut used), "report.txt");
    assert_eq!(unused_file_name("Report.TXT", &mut used), "Report-2.TXT");
    assert_eq!(unused_file_name("REPORT.txt", &mut used), "REPORT-3.txt");
}

#[test]
fn an_exhausted_bounded_search_still_returns_a_unique_name() {
    let mut used = BTreeSet::new();
    used.insert("report.txt".to_owned());
    for attempt in 2..=deskhop_helper::core::DH_FILE_LIST_MAX + 1 {
        used.insert(format!("report-{attempt}.txt"));
    }

    let expected = format!("report-{}.txt", used.len() + 1);
    assert_eq!(unused_file_name("report.txt", &mut used), expected);
}
