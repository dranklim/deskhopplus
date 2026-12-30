// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use deskhop_helper::secret_store::{Protection, RandomSource, SecretStore};

struct XorProtection {
    fail_protect: bool,
}

impl Protection for XorProtection {
    fn protect(&mut self, plain: &[u8]) -> Option<Vec<u8>> {
        if self.fail_protect {
            return None;
        }
        let mut blob = vec![0xA5, 0x5A, 0x00, 0x01];
        blob.extend(plain.iter().map(|byte| byte ^ 0xA5));
        Some(blob)
    }

    fn unprotect(&mut self, blob: &[u8]) -> Option<Vec<u8>> {
        if blob.len() < 4 || blob[..4] != [0xA5, 0x5A, 0x00, 0x01] {
            return None;
        }
        Some(blob[4..].iter().map(|byte| byte ^ 0xA5).collect())
    }
}

struct DeterministicRandom {
    byte: Rc<Cell<u8>>,
}

struct FailingRandom;

impl RandomSource for FailingRandom {
    fn fill(&mut self, _output: &mut [u8]) -> bool {
        false
    }
}

struct ZeroRandom;

impl RandomSource for ZeroRandom {
    fn fill(&mut self, output: &mut [u8]) -> bool {
        output.fill(0);
        true
    }
}

impl RandomSource for DeterministicRandom {
    fn fill(&mut self, output: &mut [u8]) -> bool {
        for target in output {
            *target = self.byte.get().max(1);
            self.byte.set(self.byte.get().wrapping_add(1));
        }
        true
    }
}

fn test_directory(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("deskhopplus-rs-{name}-{}", std::process::id()))
}

fn store(
    directory: PathBuf,
    byte: Rc<Cell<u8>>,
    fail_protect: bool,
) -> SecretStore<XorProtection, DeterministicRandom> {
    SecretStore::new(
        directory,
        XorProtection { fail_protect },
        DeterministicRandom { byte },
    )
}

#[test]
fn identity_and_board_key_round_trip_without_storing_private_bytes_in_clear() {
    let directory = test_directory("secret-store");
    let _ = fs::remove_dir_all(&directory);
    let byte = Rc::new(Cell::new(17));

    let mut first = store(directory.clone(), Rc::clone(&byte), false);
    let identity = first.load_identity().expect("identity generation failed");
    assert!(identity.persisted);
    assert_eq!(identity.private_key.len(), 32);
    assert_eq!(identity.public_key.len(), 64);
    assert_eq!(identity.key_id.len(), 8);

    let raw_identity = fs::read(directory.join("identity")).unwrap();
    assert_ne!(raw_identity, identity.private_key);

    let mut second = store(directory.clone(), Rc::clone(&byte), false);
    let reloaded = second.load_identity().unwrap();
    assert_eq!(reloaded.private_key, identity.private_key);
    assert_eq!(reloaded.public_key, identity.public_key);
    assert_eq!(reloaded.key_id, identity.key_id);

    let board_key = [0x6A; 64];
    assert!(second.save_board_key(&board_key));
    assert!(!second.save_board_key(&[0x6A; 63]));
    let mut third = store(directory.clone(), Rc::clone(&byte), false);
    assert_eq!(third.load_board_key(), board_key);

    let replacement = [0x7B; 64];
    assert!(third.save_board_key(&replacement));
    let mut fourth = store(directory.clone(), Rc::clone(&byte), false);
    assert_eq!(fourth.load_board_key(), replacement);

    third.clear_board_key();
    assert!(third.load_board_key().is_empty());

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn damaged_storage_regenerates_but_failed_writes_keep_the_memory_identity() {
    let directory = test_directory("secret-store-failures");
    let _ = fs::remove_dir_all(&directory);
    let byte = Rc::new(Cell::new(41));

    let mut ready = store(directory.clone(), Rc::clone(&byte), false);
    let original = ready.load_identity().unwrap();
    fs::write(directory.join("identity"), b"not a protected blob").unwrap();

    let mut regenerated = store(directory.clone(), Rc::clone(&byte), false);
    let replacement = regenerated.load_identity().unwrap();
    assert_eq!(replacement.private_key.len(), 32);
    assert_ne!(replacement.private_key, original.private_key);
    assert!(replacement.persisted);

    fs::remove_file(directory.join("identity")).unwrap();
    let mut memory_only = store(directory, byte, true);
    let identity = memory_only.load_identity().unwrap();
    assert!(!identity.persisted);
    assert_eq!(identity.private_key.len(), 32);
}

#[test]
fn random_failures_invalid_stored_keys_and_blocked_atomic_writes_are_safe() {
    let refused_directory = test_directory("secret-store-random-refused");
    let _ = fs::remove_dir_all(&refused_directory);
    let mut refused = SecretStore::new(
        &refused_directory,
        XorProtection {
            fail_protect: false,
        },
        FailingRandom,
    );
    let error = refused.load_identity().err().unwrap();
    assert_eq!(error, "the random source refused a helper private key");
    assert_eq!(refused.directory(), refused_directory.as_path());

    let zero_directory = test_directory("secret-store-zero-random");
    let _ = fs::remove_dir_all(&zero_directory);
    let mut zero = SecretStore::new(
        &zero_directory,
        XorProtection {
            fail_protect: false,
        },
        ZeroRandom,
    );
    let error = zero.load_identity().err().unwrap();
    assert_eq!(error, "could not draw a P-256 private key");

    let invalid_directory = test_directory("secret-store-invalid-stored");
    let _ = fs::remove_dir_all(&invalid_directory);
    fs::create_dir_all(&invalid_directory).unwrap();
    let mut invalid_blob = vec![0xA5, 0x5A, 0x00, 0x01];
    invalid_blob.extend([0u8; 32].iter().map(|byte| byte ^ 0xA5));
    fs::write(invalid_directory.join("identity"), invalid_blob).unwrap();
    let mut regenerated = store(invalid_directory.clone(), Rc::new(Cell::new(1)), false);
    assert!(regenerated.load_identity().unwrap().persisted);

    let blocked = test_directory("secret-store-blocked");
    let _ = fs::remove_dir_all(&blocked);
    fs::write(&blocked, b"not a directory").unwrap();
    let mut blocked_store = store(blocked.clone(), Rc::new(Cell::new(1)), false);
    assert!(!blocked_store.load_identity().unwrap().persisted);
    assert_eq!(fs::read(&blocked).unwrap(), b"not a directory");

    let temporary_blocked = test_directory("secret-store-temp-blocked");
    let _ = fs::remove_dir_all(&temporary_blocked);
    fs::create_dir_all(temporary_blocked.join("identity.new")).unwrap();
    let mut temporary_store = store(temporary_blocked.clone(), Rc::new(Cell::new(1)), false);
    assert!(!temporary_store.load_identity().unwrap().persisted);

    let destination_blocked = test_directory("secret-store-destination-blocked");
    let _ = fs::remove_dir_all(&destination_blocked);
    fs::create_dir_all(destination_blocked.join("identity")).unwrap();
    let mut destination_store = store(destination_blocked.clone(), Rc::new(Cell::new(1)), false);
    assert!(!destination_store.load_identity().unwrap().persisted);

    for directory in [refused_directory, zero_directory, invalid_directory] {
        let _ = fs::remove_dir_all(directory);
    }
    let _ = fs::remove_file(blocked);
    fs::remove_dir_all(temporary_blocked).unwrap();
    fs::remove_dir_all(destination_blocked).unwrap();
}

#[test]
fn empty_and_oversized_storage_blobs_are_ignored_before_unprotecting() {
    let directory = test_directory("secret-store-blob-bounds");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();

    fs::write(directory.join("board_key"), []).unwrap();
    fs::write(directory.join("identity"), vec![0; 64 * 1024]).unwrap();

    let mut bounded = store(directory.clone(), Rc::new(Cell::new(7)), false);
    assert!(bounded.load_board_key().is_empty());
    let replacement = bounded
        .load_identity()
        .expect("an invalid blob regenerates");
    assert!(replacement.persisted);

    fs::write(directory.join("board_key"), vec![0xFF; 64 * 1024]).unwrap();
    let mut oversized = store(directory.clone(), Rc::new(Cell::new(9)), false);
    assert!(oversized.load_board_key().is_empty());
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(windows)]
#[test]
fn storage_that_cannot_be_read_after_its_metadata_is_treated_as_absent() {
    use std::os::windows::fs::OpenOptionsExt;

    let directory = test_directory("secret-store-unreadable");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("board_key");
    let mut file = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    use std::io::Write;
    file.write_all(&[0xFF; 68]).unwrap();
    file.flush().unwrap();

    let mut locked = store(directory.clone(), Rc::new(Cell::new(1)), false);
    assert!(locked.load_board_key().is_empty());

    drop(file);
    fs::remove_dir_all(directory).unwrap();
}
