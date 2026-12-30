// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! The native clipboard boundary used by the controller and simulator.

use std::collections::VecDeque;
use std::path::PathBuf;

use crate::clip::FileDelivery;
use crate::clipboard_logic::{
    ClipboardCopy, ClipboardReads, SlowRead, clipboard_update_is_external,
};
use crate::file_store::FileStore;
use crate::virtual_clipboard::VirtualFileSet;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ClipboardWriteResult {
    pub sequence: Option<u32>,
    pub accepted: bool,
    pub fallback_required: bool,
}

impl ClipboardWriteResult {
    pub const fn accepted(sequence: u32) -> Self {
        Self {
            sequence: Some(sequence),
            accepted: true,
            fallback_required: false,
        }
    }

    pub const fn partial(sequence: u32) -> Self {
        Self {
            sequence: Some(sequence),
            accepted: false,
            fallback_required: false,
        }
    }

    pub const fn rejected() -> Self {
        Self {
            sequence: None,
            accepted: false,
            fallback_required: false,
        }
    }

    pub const fn fallback_required() -> Self {
        Self {
            sequence: None,
            accepted: false,
            fallback_required: true,
        }
    }
}

pub trait NativeClipboard {
    fn sequence_number(&mut self) -> u32;
    fn owner_token(&mut self) -> usize;

    fn helper_token(&self) -> usize {
        0
    }

    fn slow_read_owner(&self) -> String {
        "the clipboard owner".to_owned()
    }

    fn read_snapshot(&mut self, want_files: bool) -> ClipboardCopy;
    fn begin_read(&mut self, want_files: bool) -> Option<ClipboardCopy> {
        Some(self.read_snapshot(want_files))
    }
    fn take_read(&mut self) -> Option<ClipboardCopy> {
        None
    }
    fn write_text(&mut self, utf8: &[u8]) -> ClipboardWriteResult;
    fn write_image(&mut self, png: &[u8], expected_sequence: Option<u32>) -> ClipboardWriteResult;
    fn write_bundle(&mut self, utf8: &[u8], png: &[u8]) -> ClipboardWriteResult;
    fn write_virtual_files(&mut self, _files: &VirtualFileSet) -> ClipboardWriteResult {
        ClipboardWriteResult::fallback_required()
    }
    fn write_files(&mut self, paths: &[PathBuf]) -> ClipboardWriteResult;
    fn shutdown(&mut self) {}
}

enum ClipboardWrite {
    Text(Vec<u8>),
    Image {
        png: Vec<u8>,
        expected_sequence: Option<u32>,
    },
    Bundle {
        utf8: Vec<u8>,
        png: Vec<u8>,
    },
    VirtualFiles(VirtualFileSet),
    Files(Vec<PathBuf>),
}

pub struct ClipboardHost<C: NativeClipboard> {
    clipboard: C,
    files: FileStore,
    reads: ClipboardReads<ClipboardWrite>,
    self_sequence: u32,
    slow_read: SlowRead,
    slow_read_end_ms: Option<u32>,
    pending_copies: VecDeque<ClipboardCopy>,
    local_replacement: bool,
}

impl<C: NativeClipboard> ClipboardHost<C> {
    pub fn new(clipboard: C) -> Self {
        Self::new_with_file_store(clipboard, FileStore::new(FileStore::default_root()))
    }

    pub fn new_with_file_store(clipboard: C, files: FileStore) -> Self {
        let mut clipboard = clipboard;
        let self_sequence = clipboard.sequence_number();
        Self {
            clipboard,
            files,
            reads: ClipboardReads::new(self_sequence),
            self_sequence,
            slow_read: SlowRead::default(),
            slow_read_end_ms: None,
            pending_copies: VecDeque::new(),
            local_replacement: false,
        }
    }

    pub fn replace_file_store(&mut self, files: FileStore) {
        self.files = files;
    }

    pub fn poll(&mut self, want_files: bool) -> Option<ClipboardCopy> {
        self.poll_at(want_files, 0)
    }

    pub fn poll_at(&mut self, want_files: bool, now_ms: u32) -> Option<ClipboardCopy> {
        if let Some(copy) = self.pending_copies.pop_front() {
            return Some(copy);
        }

        if self.reads.reading() {
            if let Some(copy) = self.clipboard.take_read() {
                if self.slow_read.end() {
                    self.slow_read_end_ms = Some(self.slow_read.waited(now_ms));
                }
                self.finish_read(copy, want_files, now_ms);
                return self.pending_copies.pop_front();
            }
            return None;
        }

        let sequence = self.clipboard.sequence_number();
        let owner = self.clipboard.owner_token();
        let helper = self.clipboard.helper_token();
        let external = clipboard_update_is_external(sequence, self.self_sequence, owner, helper);
        if !self.observe_update(sequence, external) {
            return None;
        }

        match self.clipboard.begin_read(want_files) {
            Some(copy) => {
                self.finish_read(copy, want_files, now_ms);
                self.pending_copies.pop_front()
            }
            None => {
                self.slow_read.start(now_ms);
                None
            }
        }
    }

    pub fn slow_read_tick(&mut self, now_ms: u32) -> Option<u32> {
        self.slow_read
            .warn(now_ms)
            .then(|| self.slow_read.waited(now_ms))
    }

    pub fn take_slow_read_end(&mut self) -> Option<u32> {
        self.slow_read_end_ms.take()
    }

    fn finish_read(&mut self, mut copy: ClipboardCopy, want_files: bool, now_ms: u32) {
        let mut held_write = None;
        loop {
            if let Some(write) = self.reads.read_done(copy.sequence) {
                held_write = Some(write);
            }
            let helper = self.clipboard.helper_token();
            let external_read =
                clipboard_update_is_external(copy.sequence, self.self_sequence, copy.owner, helper);
            if external_read {
                self.pending_copies.push_back(copy);
            }

            let sequence = self.clipboard.sequence_number();
            let owner = self.clipboard.owner_token();
            let external =
                clipboard_update_is_external(sequence, self.self_sequence, owner, helper);
            if !self.observe_update(sequence, external) {
                if let Some(write) = held_write {
                    self.apply_write(write);
                }
                return;
            }

            match self.clipboard.begin_read(want_files) {
                Some(next) => copy = next,
                None => {
                    if let Some(write) = held_write {
                        let _ = self.reads.write(write);
                    }
                    self.slow_read.start(now_ms);
                    return;
                }
            }
        }
    }

    pub fn deliver_text(&mut self, utf8: Vec<u8>) -> bool {
        self.queue_write(ClipboardWrite::Text(utf8))
    }

    pub fn deliver_image(&mut self, png: Vec<u8>, expected_sequence: Option<u32>) -> bool {
        self.queue_write(ClipboardWrite::Image {
            png,
            expected_sequence,
        })
    }

    pub fn deliver_bundle(&mut self, utf8: Vec<u8>, png: Vec<u8>) -> bool {
        self.queue_write(ClipboardWrite::Bundle { utf8, png })
    }

    pub fn deliver_files(&mut self, delivery: FileDelivery) -> bool {
        let Ok(files) = VirtualFileSet::prepare(delivery) else {
            return false;
        };
        self.queue_write(ClipboardWrite::VirtualFiles(files))
    }

    pub fn deliver_file_paths(&mut self, paths: Vec<PathBuf>) -> bool {
        self.queue_write(ClipboardWrite::Files(paths))
    }

    pub fn reading(&self) -> bool {
        self.reads.reading()
    }

    pub fn handled_sequence(&self) -> u32 {
        self.reads.handled()
    }

    pub fn self_sequence(&self) -> u32 {
        self.self_sequence
    }

    pub fn take_local_replacement(&mut self) -> bool {
        std::mem::take(&mut self.local_replacement)
    }

    pub fn current_sequence(&mut self) -> u32 {
        self.clipboard.sequence_number()
    }

    pub fn clipboard(&self) -> &C {
        &self.clipboard
    }

    pub fn clipboard_mut(&mut self) -> &mut C {
        &mut self.clipboard
    }

    pub fn shutdown(&mut self) {
        self.clipboard.shutdown();
    }

    fn queue_write(&mut self, write: ClipboardWrite) -> bool {
        if let Some(write) = self.reads.write(write) {
            self.apply_write(write)
        } else {
            true
        }
    }

    fn observe_update(&mut self, sequence: u32, external: bool) -> bool {
        let changed = self.reads.update(sequence, external);
        if changed && external {
            self.local_replacement = true;
        }
        changed
    }

    fn apply_write(&mut self, write: ClipboardWrite) -> bool {
        let result = match write {
            ClipboardWrite::Text(utf8) => self.clipboard.write_text(&utf8),
            ClipboardWrite::Image {
                png,
                expected_sequence,
            } => self.clipboard.write_image(&png, expected_sequence),
            ClipboardWrite::Bundle { utf8, png } => self.clipboard.write_bundle(&utf8, &png),
            ClipboardWrite::VirtualFiles(files) => {
                let result = self.clipboard.write_virtual_files(&files);
                if !result.fallback_required {
                    return self.finish_write(result);
                }
                let Some(written) = self.files.write_virtual(&files) else {
                    return false;
                };
                self.clipboard.write_files(&written.paths)
            }
            ClipboardWrite::Files(paths) => self.clipboard.write_files(&paths),
        };
        self.finish_write(result)
    }

    fn finish_write(&mut self, result: ClipboardWriteResult) -> bool {
        if let Some(sequence) = result.sequence {
            self.self_sequence = sequence;
        }
        result.accepted
    }
}
