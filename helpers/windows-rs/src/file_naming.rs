// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Collision-free destination names for a received file set.

use std::collections::BTreeSet;

use crate::core::DH_FILE_LIST_MAX;

pub fn unused_file_name(name: &str, used: &mut BTreeSet<String>) -> String {
    if insert_if_unused(name, used) {
        return name.to_owned();
    }

    let extension_at = name.rfind('.').filter(|index| *index != 0);
    let (stem, extension) = match extension_at {
        Some(index) => (&name[..index], &name[index..]),
        None => (name, ""),
    };

    for attempt in 2..=DH_FILE_LIST_MAX + 1 {
        let candidate = format!("{stem}-{attempt}{extension}");
        if insert_if_unused(&candidate, used) {
            return candidate;
        }
    }

    let candidate = format!("{stem}-{}{extension}", used.len() + 1);
    used.insert(candidate.clone());
    candidate
}

fn insert_if_unused(candidate: &str, used: &mut BTreeSet<String>) -> bool {
    // NTFS compares names case-insensitively. Keeping the original spelling in
    // `used` preserves the returned path while still preventing overwrites
    // such as `report.txt` followed by `Report.txt`.
    let folded = candidate.to_uppercase();
    if used
        .iter()
        .any(|existing| existing.to_uppercase() == folded)
    {
        return false;
    }
    used.insert(candidate.to_owned());
    true
}
