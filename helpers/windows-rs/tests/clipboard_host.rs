// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::path::PathBuf;

use deskhop_helper::clipboard_host::{ClipboardHost, NativeClipboard};
use deskhop_helper::clipboard_logic::ClipboardCopy;

#[derive(Default)]
struct FakeClipboard {
    sequence: u32,
    owner: usize,
    next_copy: ClipboardCopy,
    writes: Vec<String>,
}

impl NativeClipboard for FakeClipboard {
    fn sequence_number(&mut self) -> u32 {
        self.sequence
    }

    fn owner_token(&mut self) -> usize {
        self.owner
    }

    fn read_snapshot(&mut self, _want_files: bool) -> ClipboardCopy {
        std::mem::take(&mut self.next_copy)
    }

    fn write_text(&mut self, utf8: &[u8]) -> bool {
        self.writes
            .push(format!("text:{}", String::from_utf8_lossy(utf8)));
        self.sequence = self.sequence.wrapping_add(1);
        true
    }

    fn write_image(&mut self, _png: &[u8], _expected_sequence: Option<u32>) -> bool {
        self.writes.push("image".to_owned());
        true
    }

    fn write_bundle(&mut self, _utf8: &[u8], _png: &[u8]) -> bool {
        self.writes.push("bundle".to_owned());
        true
    }

    fn write_files(&mut self, _paths: &[PathBuf]) -> bool {
        self.writes.push("files".to_owned());
        true
    }
}

#[test]
fn clipboard_host_deduplicates_external_updates_and_ignores_its_own_writes() {
    let mut clipboard = FakeClipboard {
        sequence: 41,
        owner: 7,
        ..FakeClipboard::default()
    };
    clipboard.next_copy = ClipboardCopy {
        sequence: 42,
        owner: 9,
        has_text: true,
        text: b"cross once".to_vec(),
        ..ClipboardCopy::default()
    };
    let mut host = ClipboardHost::new(clipboard);
    host.clipboard_mut().sequence = 42;
    assert_eq!(host.poll(true).unwrap().text, b"cross once");
    assert!(host.poll(true).is_none());

    host.deliver_text(b"self".to_vec());
    assert_eq!(host.self_sequence(), 43);
    assert!(host.poll(true).is_none());
    assert_eq!(host.clipboard_mut().writes, vec!["text:self"]);
}

#[test]
fn clipboard_host_keeps_file_payloads_lazy() {
    let mut clipboard = FakeClipboard {
        sequence: 10,
        owner: 13,
        ..FakeClipboard::default()
    };
    clipboard.next_copy = ClipboardCopy {
        sequence: 11,
        owner: 12,
        files: vec![deskhop_helper::clip::FileEntry {
            name: "report.txt".to_owned(),
            size: 5,
        }],
        read_files: Some(Box::new(|payload| {
            payload.extend_from_slice(b"hello");
            true
        })),
        ..ClipboardCopy::default()
    };
    let mut host = ClipboardHost::new(clipboard);
    host.clipboard_mut().sequence = 11;
    let mut copy = host.poll(true).expect("external copy");
    assert_eq!(copy.files.len(), 1);
    assert!(copy.read_files.is_some());

    let mut payload = Vec::new();
    assert!(copy.read_files.as_mut().unwrap()(&mut payload));
    assert_eq!(payload, b"hello");
}

struct DelayedClipboard {
    sequence: u32,
    owner: usize,
    owner_name: String,
    starts: usize,
    pending: Option<ClipboardCopy>,
    writes: Vec<String>,
}

impl NativeClipboard for DelayedClipboard {
    fn sequence_number(&mut self) -> u32 {
        self.sequence
    }

    fn owner_token(&mut self) -> usize {
        self.owner
    }

    fn slow_read_owner(&self) -> String {
        self.owner_name.clone()
    }

    fn read_snapshot(&mut self, _want_files: bool) -> ClipboardCopy {
        self.take_read().unwrap_or_default()
    }

    fn begin_read(&mut self, _want_files: bool) -> Option<ClipboardCopy> {
        self.starts += 1;
        None
    }

    fn take_read(&mut self) -> Option<ClipboardCopy> {
        self.pending.take()
    }

    fn write_text(&mut self, utf8: &[u8]) -> bool {
        self.writes
            .push(format!("text:{}", String::from_utf8_lossy(utf8)));
        true
    }

    fn write_image(&mut self, _png: &[u8], _expected_sequence: Option<u32>) -> bool {
        true
    }

    fn write_bundle(&mut self, _utf8: &[u8], _png: &[u8]) -> bool {
        true
    }

    fn write_files(&mut self, _paths: &[PathBuf]) -> bool {
        true
    }
}

#[test]
fn clipboard_host_polls_a_background_read_without_blocking_snapshot_capture() {
    let mut host = ClipboardHost::new(DelayedClipboard {
        sequence: 21,
        owner: 9,
        owner_name: "slow-editor.exe".to_owned(),
        starts: 0,
        pending: None,
        writes: Vec::new(),
    });
    host.clipboard_mut().sequence = 22;
    assert!(host.poll(true).is_none());
    assert!(host.reading());
    assert_eq!(host.clipboard().starts, 1);

    host.deliver_text(b"arriving while the source app is slow".to_vec());
    host.clipboard_mut().pending = Some(ClipboardCopy {
        sequence: 22,
        owner: 9,
        has_text: true,
        text: b"copied locally".to_vec(),
        ..ClipboardCopy::default()
    });
    let copy = host
        .poll(true)
        .expect("the completed read must be returned");

    assert_eq!(copy.text, b"copied locally");
    assert!(!host.reading());
    assert_eq!(
        host.clipboard().writes,
        ["text:arriving while the source app is slow"]
    );
}

#[test]
fn clipboard_host_reads_a_new_local_copy_before_applying_a_held_remote_write() {
    let mut host = ClipboardHost::new(DelayedClipboard {
        sequence: 21,
        owner: 9,
        owner_name: "slow-editor.exe".to_owned(),
        starts: 0,
        pending: None,
        writes: Vec::new(),
    });
    host.clipboard_mut().sequence = 22;
    assert!(host.poll(true).is_none());

    host.clipboard_mut().sequence = 23;
    host.clipboard_mut().owner = 11;
    host.clipboard_mut().pending = Some(ClipboardCopy {
        sequence: 22,
        owner: 9,
        has_text: true,
        text: b"first local copy".to_vec(),
        ..ClipboardCopy::default()
    });
    host.deliver_text(b"remote content".to_vec());

    let first = host.poll(true).expect("the completed first read");
    assert_eq!(first.text, b"first local copy");
    assert!(host.reading());
    assert_eq!(host.clipboard().starts, 2);
    assert!(host.clipboard().writes.is_empty());

    host.clipboard_mut().pending = Some(ClipboardCopy {
        sequence: 23,
        owner: 11,
        has_text: true,
        text: b"second local copy".to_vec(),
        ..ClipboardCopy::default()
    });
    let second = host
        .poll(true)
        .expect("the new local copy must not be lost");
    assert_eq!(second.text, b"second local copy");
    assert!(!host.reading());
    assert_eq!(host.clipboard().writes, ["text:remote content"]);
}

#[test]
fn clipboard_host_reports_a_read_that_holds_the_session_for_more_than_five_seconds() {
    let mut host = ClipboardHost::new(DelayedClipboard {
        sequence: 30,
        owner: 9,
        owner_name: "slow-editor.exe".to_owned(),
        starts: 0,
        pending: None,
        writes: Vec::new(),
    });
    host.clipboard_mut().sequence = 31;
    assert!(host.poll_at(true, 100).is_none());
    assert_eq!(host.slow_read_tick(5_099), None);
    assert_eq!(host.slow_read_tick(5_101), Some(5_001));
    assert_eq!(host.clipboard().slow_read_owner(), "slow-editor.exe");

    host.clipboard_mut().pending = Some(ClipboardCopy {
        sequence: 31,
        owner: 9,
        has_text: true,
        ..ClipboardCopy::default()
    });
    assert!(host.poll_at(true, 6_000).is_some());
    assert_eq!(host.take_slow_read_end(), Some(5_900));
    assert_eq!(host.take_slow_read_end(), None);
}
