// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Atomic-on-failure storage for files that arrive as one delivery.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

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
    sequence: u64,
    log: LogFn,
}

impl FileStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            sequence: 0,
            log: Box::new(|_| {}),
        }
    }

    pub fn with_log(root: impl Into<PathBuf>, log: impl FnMut(&str) + 'static) -> Self {
        Self {
            root: root.into(),
            sequence: 0,
            log: Box::new(log),
        }
    }

    pub fn default_root() -> PathBuf {
        std::env::temp_dir().join("deskhopplus")
    }

    pub fn collect_garbage(&mut self) {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return;
        };
        let mut removed = 0usize;
        let mut failed = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            let result = if path.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            if result.is_ok() {
                removed += 1;
            } else {
                failed += 1;
            }
        }
        if removed > 0 {
            (self.log)(&format!(
                "{removed} item(s) left by a previous run were removed"
            ));
        }
        if failed > 0 {
            (self.log)(&format!(
                "{failed} item(s) left by a previous run could not be removed"
            ));
        }
    }

    pub fn write(&mut self, delivery: &FileDelivery) -> Option<Written> {
        if delivery.files.is_empty() {
            return None;
        }

        let mut at = 0usize;
        for file in &delivery.files {
            let size = usize::try_from(file.size).ok()?;
            let Some(next) = at.checked_add(size) else {
                (self.log)("the arriving files did not add up to the payload; nothing was written");
                return None;
            };
            if next > delivery.bytes.len() {
                (self.log)("the arriving files did not add up to the payload; nothing was written");
                return None;
            }
            at = next;
        }

        let directory = self.make_directory()?;
        let mut paths = Vec::with_capacity(delivery.files.len());
        let mut used = BTreeSet::new();
        let mut at = 0usize;
        for file in &delivery.files {
            let size = usize::try_from(file.size).ok()?;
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
        if fs::create_dir_all(&self.root).is_err() {
            (self.log)("a directory for the arriving files could not be made");
            return None;
        }

        loop {
            self.sequence = self.sequence.saturating_add(1);
            let directory = self.root.join(format!("set-{}", self.sequence));
            match fs::create_dir(&directory) {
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
