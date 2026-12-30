// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use deskhop_helper::clip::{FileDelivery, FileEntry};
use deskhop_helper::file_store::FileStore;
use deskhop_helper::virtual_clipboard::VirtualFileSet;

static NEXT_ROOT: AtomicU64 = AtomicU64::new(1);

fn temporary_root() -> PathBuf {
    std::env::temp_dir().join(format!(
        "deskhopplus-rust-store-{}-{}",
        std::process::id(),
        NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
    ))
}

#[test]
fn a_file_set_is_written_whole_and_reported_by_path() {
    let root = temporary_root();
    let mut store = FileStore::new(&root);
    let delivery = FileDelivery {
        files: vec![
            FileEntry {
                name: "report.txt".to_owned(),
                size: 3,
            },
            FileEntry {
                name: "empty.bin".to_owned(),
                size: 0,
            },
            FileEntry {
                name: "data.bin".to_owned(),
                size: 4,
            },
        ],
        bytes: b"abcwxyz".to_vec(),
    };

    let written = store.write(&delivery).expect("file set must be written");

    assert_eq!(written.paths.len(), 3);
    assert_eq!(fs::read(&written.paths[0]).unwrap(), b"abc");
    assert_eq!(fs::read(&written.paths[1]).unwrap(), b"");
    assert_eq!(fs::read(&written.paths[2]).unwrap(), b"wxyz");
    for path in &written.paths {
        assert_eq!(path.parent(), Some(written.directory.as_path()));
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_virtual_file_set_can_be_materialized_without_rebuilding_its_file_boundaries() {
    let root = temporary_root();
    let _ = fs::remove_dir_all(&root);
    let mut store = FileStore::new(&root);
    let files = VirtualFileSet::prepare(FileDelivery {
        files: vec![
            FileEntry {
                name: "report.txt".to_owned(),
                size: 3,
            },
            FileEntry {
                name: "Report.txt".to_owned(),
                size: 4,
            },
        ],
        bytes: b"abcwxyz".to_vec(),
    })
    .unwrap();

    let written = store
        .write_virtual(&files)
        .expect("the fallback file set must be written");

    assert_eq!(written.paths.len(), 2);
    assert_eq!(fs::read(&written.paths[0]).unwrap(), b"abc");
    assert_eq!(fs::read(&written.paths[1]).unwrap(), b"wxyz");
    assert_eq!(
        written.paths[1].file_name().unwrap(),
        std::ffi::OsStr::new("Report-2.txt")
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_retired_virtual_file_set_cannot_be_materialized_for_fallback() {
    let root = temporary_root();
    let _ = fs::remove_dir_all(&root);
    let mut store = FileStore::new(&root);
    let files = VirtualFileSet::prepare(FileDelivery {
        files: vec![FileEntry {
            name: "report.txt".to_owned(),
            size: 1,
        }],
        bytes: b"x".to_vec(),
    })
    .unwrap();

    files.retire();

    assert!(store.write_virtual(&files).is_none());
    assert!(!root.exists());
}

#[test]
fn a_virtual_fallback_write_failure_discards_the_whole_set() {
    let root = temporary_root();
    let logs = Rc::new(RefCell::new(Vec::new()));
    let logs_in_store = Rc::clone(&logs);
    let mut store = FileStore::with_log(&root, move |line| {
        logs_in_store.borrow_mut().push(line.to_owned());
    });
    let files = VirtualFileSet::prepare(FileDelivery {
        files: vec![FileEntry {
            name: "x".repeat(259),
            size: 1,
        }],
        bytes: b"x".to_vec(),
    })
    .expect("the virtual set itself is valid");

    assert!(store.write_virtual(&files).is_none());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    assert!(
        logs.borrow()
            .iter()
            .any(|line| line == "a fallback file could not be written; the whole set was discarded")
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn colliding_delivery_names_are_suffixed_before_the_extension() {
    let root = temporary_root();
    let mut store = FileStore::new(&root);
    let delivery = FileDelivery {
        files: vec![
            FileEntry {
                name: "report.pdf".to_owned(),
                size: 1,
            },
            FileEntry {
                name: "report.pdf".to_owned(),
                size: 1,
            },
            FileEntry {
                name: ".gitignore".to_owned(),
                size: 1,
            },
            FileEntry {
                name: ".gitignore".to_owned(),
                size: 1,
            },
        ],
        bytes: b"abcd".to_vec(),
    };

    let written = store.write(&delivery).expect("file set must be written");
    let names: Vec<_> = written
        .paths
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();

    assert_eq!(
        names,
        ["report.pdf", "report-2.pdf", ".gitignore", ".gitignore-2"]
    );
    for (path, byte) in written.paths.iter().zip(delivery.bytes) {
        assert_eq!(fs::read(path).unwrap(), [byte]);
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn windows_case_colliding_delivery_names_do_not_overwrite() {
    let root = temporary_root();
    let mut store = FileStore::new(&root);
    let delivery = FileDelivery {
        files: vec![
            FileEntry {
                name: "report.txt".to_owned(),
                size: 3,
            },
            FileEntry {
                name: "Report.txt".to_owned(),
                size: 3,
            },
        ],
        bytes: b"abcxyz".to_vec(),
    };

    let written = store.write(&delivery).expect("file set must be written");
    let names: Vec<_> = written
        .paths
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();

    assert_eq!(names, ["report.txt", "Report-2.txt"]);
    assert_eq!(fs::read(&written.paths[0]).unwrap(), b"abc");
    assert_eq!(fs::read(&written.paths[1]).unwrap(), b"xyz");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn unicode_names_are_preserved_and_collisions_get_unicode_safe_suffixes() {
    let root = temporary_root();
    let mut store = FileStore::new(&root);
    let delivery = FileDelivery {
        files: vec![
            FileEntry {
                name: "\u{62a5}\u{544a}.txt".to_owned(),
                size: 2,
            },
            FileEntry {
                name: "\u{62a5}\u{544a}.txt".to_owned(),
                size: 3,
            },
            FileEntry {
                name: "ma\u{f1}ana.bin".to_owned(),
                size: 1,
            },
        ],
        bytes: b"abxyz!".to_vec(),
    };

    let written = store
        .write(&delivery)
        .expect("unicode files must be written");
    let names: Vec<_> = written
        .paths
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();

    assert_eq!(
        names,
        [
            "\u{62a5}\u{544a}.txt",
            "\u{62a5}\u{544a}-2.txt",
            "ma\u{f1}ana.bin"
        ]
    );
    assert_eq!(fs::read(&written.paths[0]).unwrap(), b"ab");
    assert_eq!(fs::read(&written.paths[1]).unwrap(), b"xyz");
    assert_eq!(fs::read(&written.paths[2]).unwrap(), b"!");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_delivery_whose_lengths_exceed_its_payload_writes_nothing() {
    let root = temporary_root();
    let mut store = FileStore::new(&root);
    let delivery = FileDelivery {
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
        bytes: b"abcde".to_vec(),
    };

    assert!(store.write(&delivery).is_none());
    assert!(
        !root.exists(),
        "a mismatched delivery must not leave a partial directory"
    );
}

#[test]
fn startup_garbage_collection_keeps_only_the_newest_numeric_set() {
    let root = temporary_root();
    for set in ["9-1", "10-1", "10-2"] {
        let directory = root.join(set);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("file.bin"), b"x").unwrap();
    }
    fs::write(root.join("loose-file"), b"x").unwrap();
    let logs = Rc::new(RefCell::new(Vec::new()));
    let logs_in_store = Rc::clone(&logs);
    let mut store = FileStore::with_log(&root, move |line| {
        logs_in_store.borrow_mut().push(line.to_owned());
    });

    store.collect_garbage();

    assert!(root.join("10-2/file.bin").exists());
    assert!(!root.join("9-1").exists());
    assert!(!root.join("10-1").exists());
    assert!(!root.join("loose-file").exists());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    assert!(
        logs.borrow()
            .iter()
            .any(|line| line.contains("3 set(s)") && line.contains("newest was kept"))
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn startup_garbage_collection_leaves_the_only_current_set_untouched() {
    let root = temporary_root();
    let current = root.join("10-2");
    fs::create_dir_all(&current).unwrap();
    fs::write(current.join("file.bin"), b"x").unwrap();
    let logs = Rc::new(RefCell::new(Vec::new()));
    let logs_in_store = Rc::clone(&logs);
    let mut store = FileStore::with_log(&root, move |line| {
        logs_in_store.borrow_mut().push(line.to_owned());
    });

    store.collect_garbage();

    assert_eq!(fs::read(current.join("file.bin")).unwrap(), b"x");
    assert!(logs.borrow().is_empty());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_write_failure_discards_the_whole_set() {
    let root = temporary_root();
    let mut store = FileStore::new(&root);
    let delivery = FileDelivery {
        files: vec![
            FileEntry {
                name: "first.bin".to_owned(),
                size: 1,
            },
            FileEntry {
                name: "x".repeat(300),
                size: 1,
            },
        ],
        bytes: b"ab".to_vec(),
    };

    assert!(store.write(&delivery).is_none());
    let leftovers = fs::read_dir(&root)
        .map(|entries| entries.flatten().count())
        .unwrap_or(0);
    assert_eq!(
        leftovers, 0,
        "one successful write must not leave a partial delivery"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_root_occupied_by_a_file_writes_nothing_and_preserves_that_file() {
    let root = temporary_root();
    fs::write(&root, b"occupied").unwrap();
    let mut store = FileStore::new(&root);
    let delivery = FileDelivery {
        files: vec![FileEntry {
            name: "report.txt".to_owned(),
            size: 1,
        }],
        bytes: b"x".to_vec(),
    };

    assert!(store.write(&delivery).is_none());
    assert_eq!(fs::read(&root).unwrap(), b"occupied");
    let _ = fs::remove_file(root);
}

#[test]
fn empty_deliveries_and_unsafe_names_are_discarded_without_creating_a_set() {
    let root = temporary_root();
    let _ = fs::remove_dir_all(&root);
    let mut store = FileStore::new(&root);

    assert!(
        store
            .write(&FileDelivery {
                files: Vec::new(),
                bytes: Vec::new(),
            })
            .is_none()
    );
    assert!(!root.exists());

    let logs = Rc::new(RefCell::new(Vec::new()));
    let logs_in_store = Rc::clone(&logs);
    let mut store = FileStore::with_log(&root, move |line| {
        logs_in_store.borrow_mut().push(line.to_owned());
    });
    let unsafe_name = FileDelivery {
        files: vec![FileEntry {
            name: "../outside.txt".to_owned(),
            size: 1,
        }],
        bytes: b"x".to_vec(),
    };
    assert!(store.write(&unsafe_name).is_none());
    assert_eq!(
        logs.borrow().as_slice(),
        ["an arriving file had no safe name; the whole set was discarded"]
    );
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);

    store.collect_garbage();
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn default_root_names_the_shared_temp_directory_and_missing_roots_are_ignored() {
    assert_eq!(
        FileStore::default_root(),
        std::env::temp_dir().join("deskhopplus")
    );
    let missing = temporary_root();
    let _ = fs::remove_dir_all(&missing);
    FileStore::new(&missing).collect_garbage();
    assert!(!missing.exists());
}

#[cfg(target_pointer_width = "64")]
#[test]
fn a_size_sum_that_overflows_usize_is_reported_before_any_directory_is_made() {
    let root = temporary_root();
    let _ = fs::remove_dir_all(&root);
    let logs = Rc::new(RefCell::new(Vec::new()));
    let logs_out = Rc::clone(&logs);
    let mut store = FileStore::with_log(&root, move |line| {
        logs_out.borrow_mut().push(line.to_owned());
    });
    let delivery = FileDelivery {
        files: vec![
            FileEntry {
                name: "first.bin".to_owned(),
                size: 1,
            },
            FileEntry {
                name: "impossible.bin".to_owned(),
                size: u64::MAX,
            },
        ],
        bytes: vec![1],
    };

    assert!(store.write(&delivery).is_none());
    assert!(!root.exists());
    assert_eq!(
        logs.borrow().as_slice(),
        ["the arriving files did not add up to the payload; nothing was written"]
    );
}

#[test]
fn an_existing_sequence_directory_is_skipped_without_overwriting_it() {
    let root = temporary_root();
    let _ = fs::remove_dir_all(&root);
    let mut store = FileStore::new(&root);
    let delivery = FileDelivery {
        files: vec![FileEntry {
            name: "report.txt".to_owned(),
            size: 1,
        }],
        bytes: b"x".to_vec(),
    };
    let first = store.write(&delivery).unwrap();
    let run = first
        .directory
        .file_name()
        .unwrap()
        .to_string_lossy()
        .trim_end_matches("-1")
        .to_owned();
    let occupied = root.join(format!("{run}-2"));
    fs::create_dir(&occupied).unwrap();
    fs::write(occupied.join("keep.txt"), b"keep").unwrap();

    let second = store.write(&delivery).unwrap();
    assert_eq!(
        second.directory.file_name().unwrap().to_string_lossy(),
        format!("{run}-3")
    );
    assert_eq!(fs::read(occupied.join("keep.txt")).unwrap(), b"keep");
    let _ = fs::remove_dir_all(root);
}

#[cfg(target_os = "linux")]
#[test]
fn a_directory_creation_failure_after_root_setup_is_retried_as_no_other_errors() {
    let logs = Rc::new(RefCell::new(Vec::new()));
    let logs_out = Rc::clone(&logs);
    let mut store = FileStore::with_log("/proc/self/fd", move |line| {
        logs_out.borrow_mut().push(line.to_owned());
    });

    assert!(
        store
            .write(&FileDelivery {
                files: vec![FileEntry {
                    name: "report.txt".to_owned(),
                    size: 1,
                }],
                bytes: b"x".to_vec(),
            })
            .is_none()
    );
    assert_eq!(
        logs.borrow().as_slice(),
        ["a directory for the arriving files could not be made"]
    );
}
