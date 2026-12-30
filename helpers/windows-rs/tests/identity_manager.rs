// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use deskhop_helper::secret_store::{
    HardwareIdentityError, HardwareIdentityProvider, IdentityBackend, IdentityManager,
    LoadedIdentity, Protection, RandomSource, SecretStore,
};
use deskhop_helper::session::Identity as SessionIdentity;

struct XorProtection;

impl Protection for XorProtection {
    fn protect(&mut self, plain: &[u8]) -> Option<Vec<u8>> {
        Some(plain.iter().map(|byte| byte ^ 0xA5).collect())
    }

    fn unprotect(&mut self, blob: &[u8]) -> Option<Vec<u8>> {
        Some(blob.iter().map(|byte| byte ^ 0xA5).collect())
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

struct FailingRandom;

impl RandomSource for FailingRandom {
    fn fill(&mut self, _output: &mut [u8]) -> bool {
        false
    }
}

enum HardwareAction {
    Create(Result<SessionIdentity, HardwareIdentityError>),
    Open(Result<SessionIdentity, String>),
}

struct ScriptedHardware {
    actions: VecDeque<HardwareAction>,
    calls: Rc<RefCell<Vec<&'static str>>>,
}

impl HardwareIdentityProvider for ScriptedHardware {
    fn create(&mut self) -> Result<SessionIdentity, HardwareIdentityError> {
        self.calls.borrow_mut().push("create");
        match self.actions.pop_front() {
            Some(HardwareAction::Create(result)) => result,
            _ => panic!("the test did not script hardware identity creation"),
        }
    }

    fn open(&mut self) -> Result<SessionIdentity, String> {
        self.calls.borrow_mut().push("open");
        match self.actions.pop_front() {
            Some(HardwareAction::Open(result)) => result,
            _ => panic!("the test did not script hardware identity opening"),
        }
    }
}

struct ManagerParts {
    manager: IdentityManager<XorProtection, DeterministicRandom, ScriptedHardware>,
    calls: Rc<RefCell<Vec<&'static str>>>,
}

fn session(seed: u8) -> SessionIdentity {
    SessionIdentity::from_private_key([seed; 64], [seed.wrapping_add(1); 8], [seed.max(1); 32])
}

fn manager(directory: PathBuf, actions: impl IntoIterator<Item = HardwareAction>) -> ManagerParts {
    let calls = Rc::new(RefCell::new(Vec::new()));
    ManagerParts {
        manager: IdentityManager::new(
            directory,
            XorProtection,
            DeterministicRandom {
                byte: Rc::new(Cell::new(17)),
            },
            ScriptedHardware {
                actions: actions.into_iter().collect(),
                calls: Rc::clone(&calls),
            },
        ),
        calls,
    }
}

fn test_directory(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("deskhopplus-rs-{name}-{}", std::process::id()))
}

fn assert_identity(identity: &LoadedIdentity, backend: IdentityBackend, key: u8) {
    assert_eq!(identity.backend, backend);
    assert_eq!(identity.session.public_key, [key; 64]);
    assert_eq!(identity.session.key_id, [key.wrapping_add(1); 8]);
}

#[test]
fn an_existing_dpapi_identity_is_never_migrated_to_tpm() {
    let directory = test_directory("identity-existing-dpapi");
    let _ = fs::remove_dir_all(&directory);
    let mut original = SecretStore::new(
        &directory,
        XorProtection,
        DeterministicRandom {
            byte: Rc::new(Cell::new(17)),
        },
    );
    let original = original.load_identity().unwrap();
    let expected_public = original.public_key;
    let expected_id = original.key_id;

    let mut parts = manager(directory.clone(), []);
    let loaded = parts.manager.load_identity().unwrap();

    assert_eq!(loaded.backend, IdentityBackend::Dpapi);
    assert!(loaded.persisted);
    assert_eq!(loaded.session.public_key, expected_public);
    assert_eq!(loaded.session.key_id, expected_id);
    assert!(parts.calls.borrow().is_empty());
    assert!(!directory.join("tpm-identity-v1").exists());

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_new_identity_prefers_tpm_and_later_runs_only_open_the_recorded_key() {
    let directory = test_directory("identity-new-tpm");
    let _ = fs::remove_dir_all(&directory);

    let mut first = manager(directory.clone(), [HardwareAction::Create(Ok(session(9)))]);
    let created = first.manager.load_identity().unwrap();
    assert_identity(&created, IdentityBackend::Tpm, 9);
    assert!(created.persisted);
    assert_eq!(first.calls.borrow().as_slice(), ["create"]);
    assert_eq!(
        fs::read(directory.join("tpm-identity-v1")).unwrap(),
        b"tpm\n"
    );

    let mut second = manager(directory.clone(), [HardwareAction::Open(Ok(session(9)))]);
    let opened = second.manager.load_identity().unwrap();
    assert_identity(&opened, IdentityBackend::Tpm, 9);
    assert_eq!(second.calls.borrow().as_slice(), ["open"]);

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn tpm_creation_unavailability_falls_back_explicitly_to_dpapi() {
    let directory = test_directory("identity-tpm-fallback");
    let _ = fs::remove_dir_all(&directory);
    let mut parts = manager(
        directory.clone(),
        [HardwareAction::Create(Err(
            HardwareIdentityError::Unavailable("no TPM provider".to_owned()),
        ))],
    );

    let loaded = parts.manager.load_identity().unwrap();

    assert_eq!(loaded.backend, IdentityBackend::Dpapi);
    assert!(loaded.persisted);
    assert_eq!(loaded.fallback_reason.as_deref(), Some("no TPM provider"));
    assert!(directory.join("identity").exists());
    assert!(!directory.join("tpm-identity-v1").exists());
    assert_eq!(parts.calls.borrow().as_slice(), ["create"]);

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_failed_dpapi_fallback_is_reported_without_inventing_an_identity() {
    let directory = test_directory("identity-fallback-failure");
    let _ = fs::remove_dir_all(&directory);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let mut manager = IdentityManager::new(
        directory.clone(),
        XorProtection,
        FailingRandom,
        ScriptedHardware {
            actions: [HardwareAction::Create(Err(
                HardwareIdentityError::Unavailable("no TPM provider".to_owned()),
            ))]
            .into_iter()
            .collect(),
            calls: Rc::clone(&calls),
        },
    );

    assert_eq!(
        manager.load_identity().err(),
        Some("the random source refused a helper private key".to_owned())
    );
    assert_eq!(calls.borrow().as_slice(), ["create"]);
    assert!(!directory.join("identity").exists());
    assert!(!directory.join("tpm-identity-v1").exists());
}

#[test]
fn a_failure_after_tpm_key_creation_never_creates_a_dpapi_replacement() {
    let directory = test_directory("identity-tpm-failure");
    let _ = fs::remove_dir_all(&directory);
    let mut parts = manager(
        directory.clone(),
        [HardwareAction::Create(Err(HardwareIdentityError::Failed(
            "public key export failed".to_owned(),
        )))],
    );

    let error = parts.manager.load_identity().err().unwrap();

    assert!(error.contains("refusing a replacement key"));
    assert!(error.contains("public key export failed"));
    assert!(!directory.join("identity").exists());
    assert!(!directory.join("tpm-identity-v1").exists());
    assert_eq!(parts.calls.borrow().as_slice(), ["create"]);
}

#[test]
fn a_recorded_tpm_identity_that_cannot_open_is_an_error_not_an_identity_reset() {
    let directory = test_directory("identity-tpm-missing");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("tpm-identity-v1"), b"tpm\n").unwrap();
    let mut parts = manager(
        directory.clone(),
        [HardwareAction::Open(Err(
            "the TPM key is missing".to_owned()
        ))],
    );

    let error = parts.manager.load_identity().err().unwrap();

    assert!(error.contains("refusing to replace it"));
    assert!(error.contains("the TPM key is missing"));
    assert!(!directory.join("identity").exists());
    assert_eq!(parts.calls.borrow().as_slice(), ["open"]);

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_tpm_identity_without_a_durable_marker_is_never_silently_replaced() {
    let directory = test_directory("identity-marker-blocked");
    let _ = fs::remove_dir_all(&directory);
    fs::write(&directory, b"occupied").unwrap();
    let mut parts = manager(directory.clone(), [HardwareAction::Create(Ok(session(12)))]);

    let error = parts.manager.load_identity().err().unwrap();

    assert!(error.contains("created but its marker could not be stored"));
    assert_eq!(fs::read(&directory).unwrap(), b"occupied");
    assert_eq!(parts.calls.borrow().as_slice(), ["create"]);
    fs::remove_file(directory).unwrap();
}

#[test]
fn board_key_storage_stays_in_the_dpapi_store_for_tpm_identities() {
    let directory = test_directory("identity-board-key");
    let _ = fs::remove_dir_all(&directory);
    let mut parts = manager(directory.clone(), [HardwareAction::Create(Ok(session(4)))]);
    parts.manager.load_identity().unwrap();

    assert!(parts.manager.save_board_key(&[7; 64]));
    assert_eq!(parts.manager.load_board_key(), [7; 64]);
    assert!(directory.join("board_key").exists());

    fs::remove_dir_all(directory).unwrap();
}
