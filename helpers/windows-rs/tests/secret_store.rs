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
