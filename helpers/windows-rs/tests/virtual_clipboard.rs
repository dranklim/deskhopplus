// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::clip::{FileDelivery, FileEntry};
use deskhop_helper::core::DH_FILE_LIST_MAX;
use deskhop_helper::virtual_clipboard::{
    ReleaseState, VirtualFileError, VirtualFileSet, VirtualSeek, VirtualStreamError,
};

#[test]
fn file_content_never_expires_and_can_be_pasted_repeatedly() {
    let delivery = FileDelivery {
        files: vec![FileEntry {
            name: "large.bin".to_owned(),
            size: 32_000_001,
        }],
        bytes: vec![0x5A; 32_000_001],
    };
    let files = VirtualFileSet::prepare(delivery).expect("the file set is valid");

    let first = files.open(0).expect("the first paste starts");
    let second = files.open(0).expect("the second paste starts");
    assert!(first.len() > 10_000_000);
    assert!(second.len() > 10_000_000);
    assert!(!files.is_released());
}

#[test]
fn retiring_a_file_clipboard_waits_for_active_readers_but_refuses_new_ones() {
    let delivery = FileDelivery {
        files: vec![FileEntry {
            name: "report.txt".to_owned(),
            size: 5,
        }],
        bytes: b"hello".to_vec(),
    };
    let files = VirtualFileSet::prepare(delivery).expect("the file set is valid");
    let mut active = files.open(0).expect("the paste starts");
    let mut cloned = active
        .clone_stream()
        .expect("the active paste can be cloned");

    assert_eq!(files.retire(), ReleaseState::WaitingForReaders);
    assert!(files.open(0).is_none());
    assert!(active.clone_stream().is_none());
    let mut bytes = [0; 5];
    assert_eq!(active.read(&mut bytes), 5);
    assert_eq!(&bytes, b"hello");
    assert_eq!(cloned.read(&mut bytes), 5);
    assert_eq!(&bytes, b"hello");

    drop(active);
    assert!(!files.is_released());
    drop(cloned);
    assert!(files.is_released());
    assert_eq!(files.retire(), ReleaseState::Released);
}

#[test]
fn retiring_an_unused_file_clipboard_releases_its_content_immediately() {
    let files = VirtualFileSet::prepare(FileDelivery {
        files: vec![FileEntry {
            name: "unused.bin".to_owned(),
            size: 4,
        }],
        bytes: b"data".to_vec(),
    })
    .unwrap();

    assert_eq!(files.retire(), ReleaseState::Released);
    assert!(files.is_released());
    assert!(!files.is_available());
}

#[test]
fn multiple_files_keep_their_boundaries_and_collision_safe_names() {
    let delivery = FileDelivery {
        files: vec![
            FileEntry {
                name: "report.txt".to_owned(),
                size: 3,
            },
            FileEntry {
                name: "Report.TXT".to_owned(),
                size: 2,
            },
        ],
        bytes: b"abcde".to_vec(),
    };
    let files = VirtualFileSet::prepare(delivery).expect("the file set is valid");

    assert_eq!(
        files
            .files()
            .iter()
            .map(|file| file.name.as_str())
            .collect::<Vec<_>>(),
        ["report.txt", "Report-2.TXT"]
    );
    let mut report = files.open(0).unwrap();
    let mut second = files.open(1).unwrap();
    let mut first_bytes = [0; 3];
    let mut second_bytes = [0; 2];
    assert_eq!(report.read(&mut first_bytes), 3);
    assert_eq!(second.read(&mut second_bytes), 2);
    assert_eq!(&first_bytes, b"abc");
    assert_eq!(&second_bytes, b"de");
}

#[test]
fn streams_seek_and_read_without_copying_the_whole_file_set() {
    let files = VirtualFileSet::prepare(FileDelivery {
        files: vec![
            FileEntry {
                name: "first.bin".to_owned(),
                size: 3,
            },
            FileEntry {
                name: "second.bin".to_owned(),
                size: 4,
            },
        ],
        bytes: b"abcdefg".to_vec(),
    })
    .unwrap();
    let mut stream = files.open(1).unwrap();

    assert_eq!(stream.len(), 4);
    assert_eq!(stream.position(), 0);
    assert_eq!(stream.seek(2, VirtualSeek::Start), Ok(2));
    let mut bytes = [0; 2];
    assert_eq!(stream.read(&mut bytes), 2);
    assert_eq!(&bytes, b"fg");
    assert_eq!(stream.seek(-1, VirtualSeek::Current), Ok(3));
    bytes.fill(0);
    assert_eq!(stream.read(&mut bytes), 1);
    assert_eq!(bytes, [b'g', 0]);
    assert_eq!(stream.seek(-2, VirtualSeek::End), Ok(2));
    assert_eq!(
        stream.seek(-1, VirtualSeek::Start),
        Err(VirtualStreamError::InvalidPosition)
    );
    assert_eq!(stream.seek(5, VirtualSeek::Start), Ok(5));
    assert_eq!(stream.position(), 5);
    bytes.fill(0);
    assert_eq!(stream.read(&mut bytes), 0);
    assert_eq!(bytes, [0, 0]);
    assert_eq!(stream.position(), 5);
    assert_eq!(stream.seek(-2, VirtualSeek::End), Ok(2));
}

#[test]
fn empty_files_invalid_indices_and_exhausted_streams_have_defined_reads() {
    let files = VirtualFileSet::prepare(FileDelivery {
        files: vec![FileEntry {
            name: "empty.bin".to_owned(),
            size: 0,
        }],
        bytes: Vec::new(),
    })
    .unwrap();
    assert!(files.is_available());
    assert!(files.open(1).is_none());
    let mut stream = files.open(0).unwrap();
    assert!(stream.is_empty());
    assert_eq!(stream.len(), 0);
    assert_eq!(stream.read(&mut [0; 1]), 0);
}

#[test]
fn invalid_virtual_file_sets_are_refused_before_publication() {
    assert_eq!(
        VirtualFileSet::prepare(FileDelivery {
            files: Vec::new(),
            bytes: Vec::new(),
        })
        .err(),
        Some(VirtualFileError::Empty)
    );

    let too_many = FileDelivery {
        files: (0..=DH_FILE_LIST_MAX)
            .map(|_| FileEntry {
                name: "empty".to_owned(),
                size: 0,
            })
            .collect(),
        bytes: Vec::new(),
    };
    assert_eq!(
        VirtualFileSet::prepare(too_many).err(),
        Some(VirtualFileError::InvalidSizes)
    );

    let mismatched = FileDelivery {
        files: vec![FileEntry {
            name: "report.txt".to_owned(),
            size: 2,
        }],
        bytes: b"x".to_vec(),
    };
    assert_eq!(
        VirtualFileSet::prepare(mismatched).err(),
        Some(VirtualFileError::InvalidSizes)
    );

    let overflowing = FileDelivery {
        files: vec![
            FileEntry {
                name: "first.bin".to_owned(),
                size: u64::MAX,
            },
            FileEntry {
                name: "second.bin".to_owned(),
                size: 1,
            },
        ],
        bytes: Vec::new(),
    };
    assert_eq!(
        VirtualFileSet::prepare(overflowing).err(),
        Some(VirtualFileError::InvalidSizes)
    );

    let unsafe_name = FileDelivery {
        files: vec![FileEntry {
            name: "../outside".to_owned(),
            size: 0,
        }],
        bytes: Vec::new(),
    };
    assert_eq!(
        VirtualFileSet::prepare(unsafe_name).err(),
        Some(VirtualFileError::UnsafeName)
    );

    let long_name = FileDelivery {
        files: vec![FileEntry {
            name: "x".repeat(260),
            size: 0,
        }],
        bytes: Vec::new(),
    };
    assert_eq!(
        VirtualFileSet::prepare(long_name).err(),
        Some(VirtualFileError::NameTooLong)
    );
}

#[test]
fn a_board_authorized_64_mib_file_is_not_rejected_by_a_helper_local_cap() {
    let files = VirtualFileSet::prepare(FileDelivery {
        files: vec![FileEntry {
            name: "large.bin".to_owned(),
            size: 64 * 1024 * 1024,
        }],
        bytes: vec![0; 64 * 1024 * 1024],
    })
    .expect("the board's maximum payload must reach the clipboard");

    assert!(files.is_available());
    assert!(files.open(0).is_some());
}
