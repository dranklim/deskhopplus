// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;

use deskhop_helper::clip::{FileDelivery, FileEntry};
use deskhop_helper::clipboard_host::{ClipboardHost, ClipboardWriteResult, NativeClipboard};
use deskhop_helper::clipboard_logic::ClipboardCopy;
use deskhop_helper::file_store::FileStore;
use deskhop_helper::virtual_clipboard::VirtualFileSet;

#[derive(Clone, Copy, Default)]
enum VirtualWriteMode {
    #[default]
    Accepted,
    Fallback,
    Rejected,
}

struct FakeClipboard {
    sequence: u32,
    owner: usize,
    overwrite_after_write_capture: Option<u32>,
    return_no_sequence: bool,
    next_copy: ClipboardCopy,
    virtual_write_mode: VirtualWriteMode,
    published: Option<VirtualFileSet>,
    shutdowns: usize,
    writes: Vec<String>,
}

impl Default for FakeClipboard {
    fn default() -> Self {
        Self {
            sequence: 0,
            owner: 0,
            overwrite_after_write_capture: None,
            return_no_sequence: false,
            next_copy: ClipboardCopy::default(),
            virtual_write_mode: VirtualWriteMode::Accepted,
            published: None,
            shutdowns: 0,
            writes: Vec::new(),
        }
    }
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

    fn write_text(&mut self, utf8: &[u8]) -> ClipboardWriteResult {
        self.writes
            .push(format!("text:{}", String::from_utf8_lossy(utf8)));
        self.sequence = self.sequence.wrapping_add(1);
        let captured = self.sequence;
        if let Some(sequence) = self.overwrite_after_write_capture.take() {
            self.sequence = sequence;
        }
        if self.return_no_sequence {
            ClipboardWriteResult::rejected()
        } else {
            ClipboardWriteResult::accepted(captured)
        }
    }

    fn write_image(
        &mut self,
        _png: &[u8],
        _expected_sequence: Option<u32>,
    ) -> ClipboardWriteResult {
        self.writes.push("image".to_owned());
        self.sequence = self.sequence.wrapping_add(1);
        if self.return_no_sequence {
            ClipboardWriteResult::rejected()
        } else {
            ClipboardWriteResult::accepted(self.sequence)
        }
    }

    fn write_bundle(&mut self, _utf8: &[u8], _png: &[u8]) -> ClipboardWriteResult {
        self.writes.push("bundle".to_owned());
        self.sequence = self.sequence.wrapping_add(1);
        if self.return_no_sequence {
            ClipboardWriteResult::rejected()
        } else {
            ClipboardWriteResult::accepted(self.sequence)
        }
    }

    fn write_virtual_files(&mut self, files: &VirtualFileSet) -> ClipboardWriteResult {
        self.writes.push("virtual".to_owned());
        match self.virtual_write_mode {
            VirtualWriteMode::Accepted => {
                self.published = Some(files.clone());
                self.sequence = self.sequence.wrapping_add(1);
                if self.return_no_sequence {
                    ClipboardWriteResult::rejected()
                } else {
                    ClipboardWriteResult::accepted(self.sequence)
                }
            }
            VirtualWriteMode::Fallback => ClipboardWriteResult::fallback_required(),
            VirtualWriteMode::Rejected => ClipboardWriteResult::rejected(),
        }
    }

    fn write_files(&mut self, _paths: &[PathBuf]) -> ClipboardWriteResult {
        self.writes.push("files".to_owned());
        self.sequence = self.sequence.wrapping_add(1);
        if self.return_no_sequence {
            ClipboardWriteResult::rejected()
        } else {
            ClipboardWriteResult::accepted(self.sequence)
        }
    }

    fn shutdown(&mut self) {
        self.shutdowns += 1;
    }
}

#[test]
fn clipboard_host_records_the_sequence_read_while_it_held_the_clipboard() {
    let mut clipboard = FakeClipboard {
        sequence: 10,
        owner: 7,
        overwrite_after_write_capture: Some(12),
        ..FakeClipboard::default()
    };
    clipboard.next_copy = ClipboardCopy {
        sequence: 12,
        owner: 9,
        has_text: true,
        text: b"local copy after the remote write".to_vec(),
        ..ClipboardCopy::default()
    };
    let mut host = ClipboardHost::new(clipboard);

    assert!(host.deliver_text(b"remote text".to_vec()));
    assert_eq!(host.self_sequence(), 11);

    let copied = host
        .poll(true)
        .expect("the local copy after the helper write must still cross");
    assert_eq!(copied.text, b"local copy after the remote write");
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

    fn write_text(&mut self, utf8: &[u8]) -> ClipboardWriteResult {
        self.writes
            .push(format!("text:{}", String::from_utf8_lossy(utf8)));
        self.sequence = self.sequence.wrapping_add(1);
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_image(
        &mut self,
        _png: &[u8],
        _expected_sequence: Option<u32>,
    ) -> ClipboardWriteResult {
        self.sequence = self.sequence.wrapping_add(1);
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_bundle(&mut self, _utf8: &[u8], _png: &[u8]) -> ClipboardWriteResult {
        self.sequence = self.sequence.wrapping_add(1);
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_files(&mut self, _paths: &[PathBuf]) -> ClipboardWriteResult {
        self.sequence = self.sequence.wrapping_add(1);
        ClipboardWriteResult::accepted(self.sequence)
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
fn clipboard_host_reports_an_external_replacement_before_its_read_completes() {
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
    assert!(host.take_local_replacement());
    assert!(!host.take_local_replacement());

    host.clipboard_mut().pending = Some(ClipboardCopy {
        sequence: 22,
        owner: 9,
        has_text: true,
        text: b"copied locally".to_vec(),
        ..ClipboardCopy::default()
    });
    assert_eq!(host.poll(true).unwrap().text, b"copied locally");
    assert!(!host.take_local_replacement());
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

#[test]
fn clipboard_host_delivers_every_native_format_and_reports_sequences() {
    let mut host = ClipboardHost::new(FakeClipboard::default());
    assert_eq!(host.handled_sequence(), 0);
    assert_eq!(host.current_sequence(), 0);
    assert_eq!(host.clipboard().slow_read_owner(), "the clipboard owner");

    assert!(host.deliver_image(vec![1, 2, 3], Some(9)));
    assert!(host.deliver_bundle(b"caption".to_vec(), vec![4, 5]));
    assert!(host.deliver_file_paths(vec![PathBuf::from("report.txt")]));
    assert_eq!(host.current_sequence(), 3);
    assert_eq!(host.clipboard().writes, ["image", "bundle", "files"]);

    let mut native_without_cleanup = ClipboardHost::new(DefaultTakeClipboard { sequence: 4 });
    native_without_cleanup.shutdown();
}

#[test]
fn virtual_file_delivery_never_creates_temporary_files_and_can_be_read_repeatedly() {
    let root = std::env::temp_dir().join(format!(
        "deskhopplus-no-fallback-files-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let mut host =
        ClipboardHost::new_with_file_store(FakeClipboard::default(), FileStore::new(&root));
    let delivery = FileDelivery {
        files: vec![FileEntry {
            name: "report.bin".to_owned(),
            size: 6,
        }],
        bytes: b"abcdef".to_vec(),
    };

    assert!(host.deliver_files(delivery));
    assert_eq!(host.clipboard().writes, ["virtual"]);
    assert!(!root.exists());

    let published = host.clipboard().published.as_ref().unwrap();
    let mut first = published.open(0).unwrap();
    let mut second = published.open(0).unwrap();
    let mut first_bytes = [0; 6];
    let mut second_bytes = [0; 6];
    assert_eq!(first.read(&mut first_bytes), 6);
    assert_eq!(second.read(&mut second_bytes), 6);
    assert_eq!(&first_bytes, b"abcdef");
    assert_eq!(&second_bytes, b"abcdef");
    host.shutdown();
    assert_eq!(host.clipboard().shutdowns, 1);
}

#[test]
fn ole_fallback_writes_the_same_virtual_files_before_publishing_cf_hdrop() {
    let root =
        std::env::temp_dir().join(format!("deskhopplus-fallback-files-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mut host = ClipboardHost::new_with_file_store(
        FakeClipboard {
            virtual_write_mode: VirtualWriteMode::Fallback,
            ..FakeClipboard::default()
        },
        FileStore::new(&root),
    );

    assert!(host.deliver_files(FileDelivery {
        files: vec![
            FileEntry {
                name: "first.txt".to_owned(),
                size: 3,
            },
            FileEntry {
                name: "first.txt".to_owned(),
                size: 2,
            },
        ],
        bytes: b"abcde".to_vec(),
    }));

    assert_eq!(host.clipboard().writes, ["virtual", "files"]);
    let written = fs::read_dir(&root)
        .unwrap()
        .flatten()
        .next()
        .expect("fallback directory")
        .path();
    assert_eq!(fs::read(written.join("first.txt")).unwrap(), b"abc");
    assert_eq!(fs::read(written.join("first-2.txt")).unwrap(), b"de");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn invalid_file_deliveries_never_reach_a_native_clipboard() {
    let root =
        std::env::temp_dir().join(format!("deskhopplus-invalid-files-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mut host =
        ClipboardHost::new_with_file_store(FakeClipboard::default(), FileStore::new(&root));

    assert!(!host.deliver_files(FileDelivery {
        files: vec![FileEntry {
            name: "short.bin".to_owned(),
            size: 1,
        }],
        bytes: Vec::new(),
    }));

    assert!(host.clipboard().writes.is_empty());
    assert!(host.clipboard().published.is_none());
    assert!(!root.exists());
}

#[test]
fn a_native_virtual_refusal_does_not_silently_create_fallback_files() {
    let root = std::env::temp_dir().join(format!(
        "deskhopplus-refused-virtual-files-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let mut host = ClipboardHost::new_with_file_store(
        FakeClipboard {
            virtual_write_mode: VirtualWriteMode::Rejected,
            ..FakeClipboard::default()
        },
        FileStore::new(&root),
    );

    assert!(!host.deliver_files(FileDelivery {
        files: vec![FileEntry {
            name: "refused.bin".to_owned(),
            size: 1,
        }],
        bytes: b"x".to_vec(),
    }));

    assert_eq!(host.clipboard().writes, ["virtual"]);
    assert!(host.clipboard().published.is_none());
    assert!(!root.exists());
}

#[test]
fn a_write_without_a_captured_sequence_does_not_hide_the_next_external_copy() {
    let mut clipboard = FakeClipboard {
        sequence: 10,
        owner: 7,
        return_no_sequence: true,
        ..FakeClipboard::default()
    };
    clipboard.next_copy = ClipboardCopy {
        sequence: 11,
        owner: 9,
        has_text: true,
        text: b"the next copy".to_vec(),
        ..ClipboardCopy::default()
    };
    let mut host = ClipboardHost::new(clipboard);

    assert!(!host.deliver_text(b"remote text".to_vec()));
    assert_eq!(host.self_sequence(), 10);
    let copied = host
        .poll(true)
        .expect("an uncaptured write must not suppress a copy");
    assert_eq!(copied.text, b"the next copy");
}

struct DefaultTakeClipboard {
    sequence: u32,
}

impl NativeClipboard for DefaultTakeClipboard {
    fn sequence_number(&mut self) -> u32 {
        self.sequence
    }

    fn owner_token(&mut self) -> usize {
        7
    }

    fn read_snapshot(&mut self, _want_files: bool) -> ClipboardCopy {
        ClipboardCopy::default()
    }

    fn begin_read(&mut self, _want_files: bool) -> Option<ClipboardCopy> {
        None
    }

    fn write_text(&mut self, _utf8: &[u8]) -> ClipboardWriteResult {
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_image(
        &mut self,
        _png: &[u8],
        _expected_sequence: Option<u32>,
    ) -> ClipboardWriteResult {
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_bundle(&mut self, _utf8: &[u8], _png: &[u8]) -> ClipboardWriteResult {
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_files(&mut self, _paths: &[PathBuf]) -> ClipboardWriteResult {
        ClipboardWriteResult::accepted(self.sequence)
    }
}

#[test]
fn a_background_read_that_has_not_finished_returns_without_blocking() {
    let mut host = ClipboardHost::new(DefaultTakeClipboard { sequence: 1 });
    host.clipboard_mut().sequence = 2;
    assert!(host.poll_at(true, 10).is_none());
    assert!(host.reading());
    assert!(host.poll_at(true, 20).is_none());
    assert_eq!(host.take_slow_read_end(), None);
}

struct BurstClipboard {
    calls: VecDeque<u32>,
    copies: VecDeque<ClipboardCopy>,
    sequence: u32,
}

impl NativeClipboard for BurstClipboard {
    fn sequence_number(&mut self) -> u32 {
        self.calls.pop_front().unwrap_or(self.sequence)
    }

    fn owner_token(&mut self) -> usize {
        17
    }

    fn read_snapshot(&mut self, _want_files: bool) -> ClipboardCopy {
        ClipboardCopy::default()
    }

    fn begin_read(&mut self, _want_files: bool) -> Option<ClipboardCopy> {
        self.copies.pop_front()
    }

    fn write_text(&mut self, _utf8: &[u8]) -> ClipboardWriteResult {
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_image(
        &mut self,
        _png: &[u8],
        _expected_sequence: Option<u32>,
    ) -> ClipboardWriteResult {
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_bundle(&mut self, _utf8: &[u8], _png: &[u8]) -> ClipboardWriteResult {
        ClipboardWriteResult::accepted(self.sequence)
    }

    fn write_files(&mut self, _paths: &[PathBuf]) -> ClipboardWriteResult {
        ClipboardWriteResult::accepted(self.sequence)
    }
}

struct PartiallyWrittenClipboard {
    sequence: u32,
}

impl NativeClipboard for PartiallyWrittenClipboard {
    fn sequence_number(&mut self) -> u32 {
        self.sequence
    }

    fn owner_token(&mut self) -> usize {
        9
    }

    fn read_snapshot(&mut self, _want_files: bool) -> ClipboardCopy {
        ClipboardCopy::default()
    }

    fn write_text(&mut self, _utf8: &[u8]) -> ClipboardWriteResult {
        ClipboardWriteResult::rejected()
    }

    fn write_image(
        &mut self,
        _png: &[u8],
        _expected_sequence: Option<u32>,
    ) -> ClipboardWriteResult {
        self.sequence += 1;
        ClipboardWriteResult::partial(self.sequence)
    }

    fn write_bundle(&mut self, _utf8: &[u8], _png: &[u8]) -> ClipboardWriteResult {
        ClipboardWriteResult::rejected()
    }

    fn write_files(&mut self, _paths: &[PathBuf]) -> ClipboardWriteResult {
        self.sequence += 1;
        ClipboardWriteResult::partial(self.sequence)
    }
}

#[test]
fn a_partial_native_write_keeps_its_sequence_without_reporting_success() {
    let mut host = ClipboardHost::new(PartiallyWrittenClipboard { sequence: 10 });

    assert!(!host.deliver_image(vec![1, 2], None));
    assert_eq!(host.self_sequence(), 11);

    assert!(!host.deliver_file_paths(vec![PathBuf::from("partial.txt")]));
    assert_eq!(host.self_sequence(), 12);
}

fn numbered_copy(sequence: u32) -> ClipboardCopy {
    ClipboardCopy {
        sequence,
        owner: 17,
        has_text: true,
        text: vec![b'a' + sequence as u8],
        ..ClipboardCopy::default()
    }
}

#[test]
fn several_copies_that_arrive_while_one_is_being_drained_are_delivered_in_order() {
    let mut host = ClipboardHost::new(BurstClipboard {
        calls: VecDeque::from([0, 2, 3, 4, 4]),
        copies: VecDeque::from([numbered_copy(2), numbered_copy(3), numbered_copy(4)]),
        sequence: 4,
    });

    assert_eq!(host.poll(true).unwrap().text, b"c");
    assert_eq!(host.poll(true).unwrap().text, b"d");
    assert_eq!(host.poll(true).unwrap().text, b"e");
    assert!(host.poll(true).is_none());
}

#[test]
fn a_copy_owned_by_the_helper_is_not_queued_while_the_clipboard_is_reading() {
    let mut own = numbered_copy(2);
    own.owner = 0;
    own.text = b"own".to_vec();
    let mut host = ClipboardHost::new(BurstClipboard {
        calls: VecDeque::from([0, 2, 2]),
        copies: VecDeque::from([own]),
        sequence: 2,
    });
    assert!(host.poll(true).is_none());
    assert!(!host.reading());
}
