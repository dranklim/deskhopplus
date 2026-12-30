// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Clipboard timing, precedence, and bundle decisions independent of Win32.

use crate::bundle::{BundlePart, PART_PNG, PART_TEXT, pack};
use crate::clip::FileEntry;

pub type FilesProvider = Box<dyn FnMut(&mut Vec<u8>) -> bool>;

pub fn clipboard_update_is_external(
    sequence: u32,
    self_sequence: u32,
    owner: usize,
    helper: usize,
) -> bool {
    sequence != self_sequence && owner != helper
}

pub fn prefetched_image_is_current(offered_sequence: u32, current_sequence: u32) -> bool {
    offered_sequence == current_sequence
}

pub struct ClipboardReads<T> {
    handled: u32,
    reading: bool,
    held: Option<T>,
}

impl<T> ClipboardReads<T> {
    pub fn new(handled: u32) -> Self {
        Self {
            handled,
            reading: false,
            held: None,
        }
    }

    pub fn update(&mut self, sequence: u32, external: bool) -> bool {
        if self.reading || sequence == self.handled {
            return false;
        }
        self.handled = sequence;
        self.reading = external;
        external
    }

    pub fn write(&mut self, work: T) -> Option<T> {
        if self.reading {
            self.held = Some(work);
            None
        } else {
            Some(work)
        }
    }

    pub fn read_done(&mut self, sequence_read: u32) -> Option<T> {
        self.reading = false;
        if sequence_read != 0 {
            self.handled = sequence_read;
        }
        self.held.take()
    }

    pub fn reading(&self) -> bool {
        self.reading
    }

    pub fn handled(&self) -> u32 {
        self.handled
    }
}

impl<T> Default for ClipboardReads<T> {
    fn default() -> Self {
        Self::new(0)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SlowRead {
    started: u32,
    running: bool,
    warned: bool,
}

impl SlowRead {
    pub const WARN_AFTER_MS: u32 = 5_000;

    pub fn start(&mut self, now: u32) {
        self.started = now;
        self.running = true;
        self.warned = false;
    }

    pub fn warn(&mut self, now: u32) -> bool {
        if !self.running || self.warned || self.waited(now) <= Self::WARN_AFTER_MS {
            return false;
        }
        self.warned = true;
        true
    }

    pub fn end(&mut self) -> bool {
        self.running = false;
        self.warned
    }

    pub fn waited(&self, now: u32) -> u32 {
        now.wrapping_sub(self.started)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClipboardSend {
    Nothing,
    Text,
    Image,
    Bundle,
}

pub fn select_clipboard_send(
    text_bytes: usize,
    image_bytes: usize,
    bundle_limit: usize,
) -> ClipboardSend {
    if text_bytes > 0 && image_bytes > 0 {
        if text_bytes.saturating_add(image_bytes) <= bundle_limit {
            ClipboardSend::Bundle
        } else {
            ClipboardSend::Text
        }
    } else if image_bytes > 0 {
        ClipboardSend::Image
    } else if text_bytes > 0 {
        ClipboardSend::Text
    } else {
        ClipboardSend::Nothing
    }
}

#[derive(Default)]
pub struct ClipboardCopy {
    pub notes: Vec<String>,
    pub sequence: u32,
    pub owner: usize,
    pub has_text: bool,
    pub has_image: bool,
    pub files: Vec<FileEntry>,
    pub read_files: Option<FilesProvider>,
    pub text: Vec<u8>,
    pub image: Vec<u8>,
}

pub trait ClipboardEffects {
    fn local_copy(&mut self, utf8: Vec<u8>);
    fn local_image(&mut self, png: Vec<u8>);
    fn local_bundle(&mut self, bundle: Vec<u8>);
    fn local_files(&mut self, files: Vec<FileEntry>, provider: FilesProvider);
    fn log(&mut self, line: &str);
}

pub fn all_files_are_images(files: &[FileEntry]) -> bool {
    const IMAGE_EXTENSIONS: [&str; 9] = [
        ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".tif", ".tiff", ".webp", ".heic",
    ];
    !files.is_empty()
        && files.iter().all(|file| {
            file.name
                .rfind('.')
                .map(|dot| file.name[dot..].to_ascii_lowercase())
                .is_some_and(|extension| IMAGE_EXTENSIONS.contains(&extension.as_str()))
        })
}

pub fn clipboard_files_win(copy: &ClipboardCopy) -> bool {
    !copy.files.is_empty() && !(copy.has_image && all_files_are_images(&copy.files))
}

pub fn act_on_copy(
    mut copy: ClipboardCopy,
    effects: &mut dyn ClipboardEffects,
    bundle_limit: usize,
) {
    for note in &copy.notes {
        effects.log(note);
    }

    if clipboard_files_win(&copy) {
        let provider = copy
            .read_files
            .take()
            .unwrap_or_else(|| Box::new(|_: &mut Vec<u8>| false));
        effects.local_files(copy.files, provider);
        return;
    }
    if !copy.has_text && !copy.has_image {
        return;
    }

    match select_clipboard_send(copy.text.len(), copy.image.len(), bundle_limit) {
        ClipboardSend::Nothing => {
            effects.log("the clipboard offered content and then read as empty; nothing was sent")
        }
        ClipboardSend::Bundle => {
            let parts = [
                BundlePart {
                    kind: PART_TEXT,
                    bytes: &copy.text,
                },
                BundlePart {
                    kind: PART_PNG,
                    bytes: &copy.image,
                },
            ];
            deliver_bundle(pack(&parts), copy.text.len(), copy.image.len(), effects);
        }
        ClipboardSend::Image => effects.local_image(copy.image),
        ClipboardSend::Text => {
            if !copy.image.is_empty() {
                effects.log(&format!(
                    "sending {} bytes of text alone; the {}-byte picture beside it is over the bundle limit and does not travel",
                    copy.text.len(),
                    copy.image.len()
                ));
            }
            effects.local_copy(copy.text);
        }
    }
}

fn deliver_bundle(
    packed: Option<Vec<u8>>,
    text_bytes: usize,
    image_bytes: usize,
    effects: &mut dyn ClipboardEffects,
) {
    let Some(bundle) = packed else {
        effects.log("text and its picture would not pack; nothing was sent");
        return;
    };
    effects.log(&format!(
        "bundling {text_bytes} bytes of text with its {image_bytes}-byte picture"
    ));
    effects.local_bundle(bundle);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageFormat {
    None,
    Png,
    DibV5,
    Dib,
    Bitmap,
}

pub fn select_image_format(png: bool, dibv5: bool, dib: bool, bitmap: bool) -> ImageFormat {
    if png {
        ImageFormat::Png
    } else if dibv5 {
        ImageFormat::DibV5
    } else if dib {
        ImageFormat::Dib
    } else if bitmap {
        ImageFormat::Bitmap
    } else {
        ImageFormat::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct TestEffects {
        log: Option<String>,
        kind: Option<&'static str>,
        bytes: Vec<u8>,
        files: Vec<FileEntry>,
        bundle: Option<Vec<u8>>,
    }

    impl ClipboardEffects for TestEffects {
        fn local_copy(&mut self, utf8: Vec<u8>) {
            self.kind = Some("text");
            self.bytes = utf8;
        }

        fn local_image(&mut self, png: Vec<u8>) {
            self.kind = Some("image");
            self.bytes = png;
        }

        fn local_bundle(&mut self, bundle: Vec<u8>) {
            self.kind = Some("bundle");
            self.bundle = Some(bundle);
        }

        fn local_files(&mut self, files: Vec<FileEntry>, mut provider: FilesProvider) {
            let mut payload = Vec::new();
            assert!(!provider(&mut payload));
            self.kind = Some("files");
            self.files = files;
        }

        fn log(&mut self, line: &str) {
            self.log = Some(line.to_owned());
        }
    }

    #[test]
    fn copy_kinds_are_routed_to_their_matching_effects() {
        let mut text = TestEffects::default();
        act_on_copy(
            ClipboardCopy {
                has_text: true,
                text: b"hello".to_vec(),
                ..ClipboardCopy::default()
            },
            &mut text,
            100,
        );
        assert_eq!(text.kind, Some("text"));
        assert_eq!(text.bytes, b"hello");

        let mut image = TestEffects::default();
        act_on_copy(
            ClipboardCopy {
                has_image: true,
                image: b"png".to_vec(),
                ..ClipboardCopy::default()
            },
            &mut image,
            100,
        );
        assert_eq!(image.kind, Some("image"));
        assert_eq!(image.bytes, b"png");

        let mut bundle = TestEffects::default();
        act_on_copy(
            ClipboardCopy {
                has_text: true,
                has_image: true,
                text: b"hello".to_vec(),
                image: b"png".to_vec(),
                ..ClipboardCopy::default()
            },
            &mut bundle,
            100,
        );
        assert_eq!(bundle.kind, Some("bundle"));
        assert!(bundle.bundle.is_some());

        let files = vec![FileEntry {
            name: "report.txt".to_owned(),
            size: 5,
        }];
        let mut copied = TestEffects::default();
        act_on_copy(
            ClipboardCopy {
                files: files.clone(),
                ..ClipboardCopy::default()
            },
            &mut copied,
            100,
        );
        assert_eq!(copied.kind, Some("files"));
        assert_eq!(copied.files, files);
    }

    #[test]
    fn an_unpackable_bundle_is_reported_without_sending_partial_data() {
        let mut effects = TestEffects::default();
        deliver_bundle(None, 2, 4, &mut effects);

        assert_eq!(
            effects.log.as_deref(),
            Some("text and its picture would not pack; nothing was sent")
        );
        assert!(effects.bundle.is_none());
    }
}
