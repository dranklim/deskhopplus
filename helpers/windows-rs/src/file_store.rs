// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Atomic-on-failure storage for files that arrive as one delivery.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::clip::FileDelivery;
use crate::file_naming::unused_file_name;

type LogFn = Box<dyn FnMut(&str)>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Written {
    pub directory: PathBuf,
    pub paths: Vec<PathBuf>,
}

pub struct FileStore {
    root: PathBuf,
    run_order: u64,
    sequence: u64,
    log: LogFn,
}

impl FileStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            run_order: run_order(),
            sequence: 0,
            log: Box::new(|_| {}),
        }
    }

    pub fn with_log(root: impl Into<PathBuf>, log: impl FnMut(&str) + 'static) -> Self {
        Self {
            root: root.into(),
            run_order: run_order(),
            sequence: 0,
            log: Box::new(log),
        }
    }

    pub fn default_root() -> PathBuf {
        std::env::temp_dir().join("deskhopplus")
    }

    pub fn collect_garbage(&mut self) {
        self.collect_garbage_with(|path, is_directory| {
            if is_directory {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            }
        });
    }

    fn collect_garbage_with(&mut self, mut remove: impl FnMut(&Path, bool) -> std::io::Result<()>) {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return;
        };
        let sets: Vec<(OsString, PathBuf)> = entries
            .flatten()
            .map(|entry| (entry.file_name(), entry.path()))
            .collect();
        let Some(newest_name) = newest_set(&sets).map(|(name, _)| name.clone()) else {
            return;
        };
        let mut removed = 0usize;
        for (name, path) in sets {
            if name == newest_name {
                continue;
            }
            if remove(&path, path.is_dir()).is_ok() {
                removed += 1;
            }
        }
        if removed > 0 {
            (self.log)(&format!(
                "{removed} set(s) of files left by a previous run were removed; the newest was kept in case it is still on the clipboard"
            ));
        }
    }

    pub fn write(&mut self, delivery: &FileDelivery) -> Option<Written> {
        if delivery.files.is_empty() {
            return None;
        }

        let mut total = 0u64;
        for file in &delivery.files {
            let Some(next) = total.checked_add(file.size) else {
                (self.log)("the arriving files did not add up to the payload; nothing was written");
                return None;
            };
            if next > delivery.bytes.len() as u64 {
                (self.log)("the arriving files did not add up to the payload; nothing was written");
                return None;
            }
            total = next;
        }

        let directory = self.make_directory()?;
        let mut paths = Vec::with_capacity(delivery.files.len());
        let mut used = BTreeSet::new();
        let mut at = 0usize;
        for file in &delivery.files {
            let size = file.size as usize;
            let name = unused_file_name(&file.name, &mut used);
            if Path::new(&name).file_name() != Some(OsStr::new(&name)) {
                (self.log)("an arriving file had no safe name; the whole set was discarded");
                let _ = fs::remove_dir_all(&directory);
                return None;
            }

            let path = directory.join(name);
            let result = File::create(&path)
                .and_then(|mut handle| handle.write_all(&delivery.bytes[at..at + size]));
            if result.is_err() {
                (self.log)("a file that arrived could not be written; the whole set was discarded");
                let _ = fs::remove_dir_all(&directory);
                return None;
            }
            paths.push(path);
            at += size;
        }

        Some(Written { directory, paths })
    }

    fn make_directory(&mut self) -> Option<PathBuf> {
        self.make_directory_with(|path| fs::create_dir_all(path), |path| fs::create_dir(path))
    }

    fn make_directory_with(
        &mut self,
        mut create_all: impl FnMut(&Path) -> std::io::Result<()>,
        mut create: impl FnMut(&Path) -> std::io::Result<()>,
    ) -> Option<PathBuf> {
        if create_all(&self.root).is_err() {
            (self.log)("a directory for the arriving files could not be made");
            return None;
        }
        loop {
            self.sequence = self.sequence.saturating_add(1);
            let directory = self
                .root
                .join(format!("{}-{}", self.run_order, self.sequence));
            match create(&directory) {
                Ok(()) => return Some(directory),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => {
                    (self.log)("a directory for the arriving files could not be made");
                    return None;
                }
            }
        }
    }
}

fn run_order() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn numeric_set_order(name: &OsStr) -> (u64, u64) {
    let name = name.to_string_lossy();
    let (primary, secondary) = name.split_once('-').unwrap_or((&name, ""));
    (primary.parse().unwrap_or(0), secondary.parse().unwrap_or(0))
}

fn newest_set(sets: &[(OsString, PathBuf)]) -> Option<&(OsString, PathBuf)> {
    sets.iter()
        .max_by_key(|(name, _)| (numeric_set_order(name), name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_set_that_cannot_be_removed_is_left_untouched() {
        let root = std::env::temp_dir().join(format!(
            "deskhopplus-unremovable-set-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("1-1")).unwrap();
        fs::create_dir_all(root.join("2-1")).unwrap();
        let mut store = FileStore::new(&root);

        store.collect_garbage_with(|_, _| Err(std::io::Error::other("synthetic removal failure")));

        assert!(root.join("1-1").exists());
        assert!(root.join("2-1").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn an_arrival_directory_that_cannot_be_created_is_not_treated_as_a_collision() {
        let root =
            std::env::temp_dir().join(format!("deskhopplus-unwritable-set-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let logs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = std::rc::Rc::clone(&logs);
        let mut store = FileStore::with_log(&root, move |line| {
            captured.borrow_mut().push(line.to_owned());
        });

        assert!(
            store
                .make_directory_with(
                    |_| Ok(()),
                    |_| Err(std::io::Error::other("synthetic directory failure")),
                )
                .is_none()
        );

        assert_eq!(store.sequence, 1);
        assert_eq!(
            logs.borrow().as_slice(),
            ["a directory for the arriving files could not be made"]
        );
    }

    #[test]
    fn newest_set_does_not_depend_on_filesystem_entry_order() {
        let ascending = [
            (OsString::from("9-1"), PathBuf::new()),
            (OsString::from("10-1"), PathBuf::new()),
            (OsString::from("10-2"), PathBuf::new()),
            (OsString::from("loose-file"), PathBuf::new()),
        ];
        let descending = [
            (OsString::from("loose-file"), PathBuf::new()),
            (OsString::from("10-2"), PathBuf::new()),
            (OsString::from("10-1"), PathBuf::new()),
            (OsString::from("9-1"), PathBuf::new()),
        ];

        assert_eq!(
            newest_set(&ascending).map(|(name, _)| name),
            Some(&OsString::from("10-2"))
        );
        assert_eq!(
            newest_set(&descending).map(|(name, _)| name),
            Some(&OsString::from("10-2"))
        );
        assert_eq!(
            newest_set(&[
                (OsString::from("same"), PathBuf::new()),
                (OsString::from("same"), PathBuf::new()),
            ])
            .map(|(name, _)| name),
            Some(&OsString::from("same"))
        );
        assert_eq!(newest_set(&[]), None);
    }
}
