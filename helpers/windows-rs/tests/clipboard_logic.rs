// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::clip::FileEntry;
use deskhop_helper::clipboard_logic::{
    ClipboardCopy, ClipboardEffects, ClipboardReads, ClipboardSend, ImageFormat, SlowRead,
    act_on_copy, all_files_are_images, clipboard_files_win, clipboard_update_is_external,
    prefetched_image_is_current, select_clipboard_send, select_image_format,
};

#[derive(Default)]
struct Recorder {
    sent: String,
    bytes: Vec<u8>,
    files: Vec<FileEntry>,
    log: Vec<String>,
}

impl ClipboardEffects for Recorder {
    fn local_copy(&mut self, utf8: Vec<u8>) {
        self.sent = "text".to_owned();
        self.bytes = utf8;
    }

    fn local_image(&mut self, png: Vec<u8>) {
        self.sent = "image".to_owned();
        self.bytes = png;
    }

    fn local_bundle(&mut self, bundle: Vec<u8>) {
        self.sent = "bundle".to_owned();
        self.bytes = bundle;
    }

    fn local_files(
        &mut self,
        files: Vec<FileEntry>,
        mut provider: Box<dyn FnMut(&mut Vec<u8>) -> bool>,
    ) {
        let mut payload = Vec::new();
        assert!(provider(&mut payload) || payload.is_empty());
        self.sent = "files".to_owned();
        self.files = files;
    }

    fn log(&mut self, line: &str) {
        self.log.push(line.to_owned());
    }
}

fn text_copy() -> ClipboardCopy {
    ClipboardCopy {
        has_text: true,
        text: b"hello".to_vec(),
        ..ClipboardCopy::default()
    }
}

#[test]
fn self_writes_prefetch_guards_and_slow_read_warnings_follow_clipboard_history() {
    assert!(!clipboard_update_is_external(6320, 6318, 77, 77));
    assert!(!clipboard_update_is_external(6318, 6318, 0, 77));
    assert!(clipboard_update_is_external(6321, 6318, 78, 77));
    assert!(prefetched_image_is_current(6343, 6343));
    assert!(!prefetched_image_is_current(6343, 6364));

    let mut reads = ClipboardReads::new(6399);
    assert!(reads.update(6400, true));
    assert!(!reads.update(6401, true));
    assert_eq!(reads.write("first"), None);
    assert_eq!(reads.write("latest"), None);
    assert_eq!(reads.read_done(6400), Some("latest"));
    assert!(reads.update(6401, true));
    assert_eq!(reads.write("behind second read"), None);
    assert_eq!(reads.read_done(6401), Some("behind second read"));
    assert!(!reads.update(6401, true));
    assert_eq!(reads.handled(), 6401);
    assert_eq!(ClipboardReads::<()>::default().handled(), 0);
    assert_eq!(reads.read_done(0), None);
    assert_eq!(reads.handled(), 6401);

    let mut slow = SlowRead::default();
    assert!(!slow.warn(1000));
    slow.start(4_294_964_000);
    assert!(!slow.warn(4_294_964_000u32.wrapping_add(5000)));
    assert!(slow.warn(2001));
    assert_eq!(slow.waited(2001), 5297);
    assert!(!slow.warn(9000));
    assert!(slow.end());
}

#[test]
fn copy_notes_empty_payloads_and_empty_copies_have_distinct_observable_outcomes() {
    let mut noted = text_copy();
    noted.notes.push("the clipboard was unavailable".to_owned());
    let mut recorder = Recorder::default();
    act_on_copy(noted, &mut recorder, 100);
    assert_eq!(recorder.sent, "text");
    assert_eq!(recorder.log, ["the clipboard was unavailable"]);

    let mut empty = Recorder::default();
    act_on_copy(ClipboardCopy::default(), &mut empty, 100);
    assert!(empty.sent.is_empty());
    assert!(empty.log.is_empty());

    let mut recorder = Recorder::default();
    act_on_copy(
        ClipboardCopy {
            has_text: true,
            ..ClipboardCopy::default()
        },
        &mut recorder,
        100,
    );
    assert!(recorder.sent.is_empty());
    assert_eq!(
        recorder.log,
        ["the clipboard offered content and then read as empty; nothing was sent"]
    );
}

#[test]
fn copied_files_win_except_for_a_screenshot_and_its_own_image_file() {
    let mut explorer = text_copy();
    explorer.files = vec![FileEntry {
        name: "report.docx".to_owned(),
        size: 10,
    }];
    assert!(clipboard_files_win(&explorer));
    let mut recorder = Recorder::default();
    act_on_copy(explorer, &mut recorder, 100);
    assert_eq!(recorder.sent, "files");

    let screenshot = ClipboardCopy {
        has_image: true,
        image: b"png".to_vec(),
        files: vec![FileEntry {
            name: "Screenshot 1.PNG".to_owned(),
            size: 10,
        }],
        ..ClipboardCopy::default()
    };
    assert!(!clipboard_files_win(&screenshot));
    let mut recorder = Recorder::default();
    act_on_copy(screenshot, &mut recorder, 100);
    assert_eq!(recorder.sent, "image");

    let preview = ClipboardCopy {
        has_image: true,
        files: vec![
            FileEntry {
                name: "shot.png".to_owned(),
                size: 10,
            },
            FileEntry {
                name: "notes.txt".to_owned(),
                size: 5,
            },
        ],
        ..ClipboardCopy::default()
    };
    assert!(clipboard_files_win(&preview));
    assert!(!all_files_are_images(&preview.files));
}

#[test]
fn text_and_small_images_bundle_but_large_images_leave_text_alone() {
    assert_eq!(select_clipboard_send(5, 95, 100), ClipboardSend::Bundle);
    assert_eq!(select_clipboard_send(5, 96, 100), ClipboardSend::Text);
    assert_eq!(select_clipboard_send(0, 50, 100), ClipboardSend::Image);
    assert_eq!(select_clipboard_send(0, 0, 100), ClipboardSend::Nothing);

    let mut small = text_copy();
    small.has_image = true;
    small.image = b"png".to_vec();
    let mut recorder = Recorder::default();
    act_on_copy(small, &mut recorder, 100);
    assert_eq!(recorder.sent, "bundle");
    assert_eq!(
        recorder.log.last().unwrap(),
        "bundling 5 bytes of text with its 3-byte picture"
    );

    let mut large = text_copy();
    large.has_image = true;
    large.image = vec![1; 100];
    let mut recorder = Recorder::default();
    act_on_copy(large, &mut recorder, 100);
    assert_eq!(recorder.sent, "text");
    assert_eq!(recorder.bytes, b"hello");
    assert_eq!(
        recorder.log.last().unwrap(),
        "sending 5 bytes of text alone; the 100-byte picture beside it is over the bundle limit and does not travel"
    );
}

#[test]
fn image_capture_precedence_preserves_original_png_bytes() {
    assert_eq!(
        select_image_format(true, true, true, true),
        ImageFormat::Png
    );
    assert_eq!(
        select_image_format(false, true, true, true),
        ImageFormat::DibV5
    );
    assert_eq!(
        select_image_format(false, false, true, true),
        ImageFormat::Dib
    );
    assert_eq!(
        select_image_format(false, false, false, true),
        ImageFormat::Bitmap
    );
    assert_eq!(
        select_image_format(false, false, false, false),
        ImageFormat::None
    );
}
