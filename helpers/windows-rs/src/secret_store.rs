// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Protected helper identity and pinned board key storage.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr;

use crate::core;
use crate::session::Identity as SessionIdentity;

pub const PRIVATE_KEY_SIZE: usize = 32;
pub const PUBLIC_KEY_SIZE: usize = 64;
pub const KEY_ID_SIZE: usize = 8;
const MAX_PROTECTED_BLOB: u64 = 64 * 1024;
const HARDWARE_IDENTITY_MARKER: &str = "tpm-identity-v1";

pub trait Protection {
    fn protect(&mut self, plain: &[u8]) -> Option<Vec<u8>>;
    fn unprotect(&mut self, blob: &[u8]) -> Option<Vec<u8>>;
}

pub trait RandomSource {
    fn fill(&mut self, output: &mut [u8]) -> bool;
}

pub struct Identity {
    pub private_key: [u8; PRIVATE_KEY_SIZE],
    pub public_key: [u8; PUBLIC_KEY_SIZE],
    pub key_id: [u8; KEY_ID_SIZE],
    pub persisted: bool,
}

impl Drop for Identity {
    fn drop(&mut self) {
        wipe(&mut self.private_key);
    }
}

impl Identity {
    pub(crate) fn into_session_identity(mut self) -> SessionIdentity {
        let private_key = std::mem::take(&mut self.private_key);
        SessionIdentity::from_private_key(self.public_key, self.key_id, private_key)
    }
}

pub struct SecretStore<P, R> {
    directory: PathBuf,
    protection: P,
    random: R,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdentityBackend {
    Dpapi,
    Tpm,
}

pub struct LoadedIdentity {
    pub session: SessionIdentity,
    pub backend: IdentityBackend,
    pub persisted: bool,
    pub fallback_reason: Option<String>,
}

#[derive(Debug)]
pub enum HardwareIdentityError {
    Unavailable(String),
    Failed(String),
}

pub trait HardwareIdentityProvider {
    fn create(&mut self) -> Result<SessionIdentity, HardwareIdentityError>;
    fn open(&mut self) -> Result<SessionIdentity, String>;
}

pub struct IdentityManager<P, R, H> {
    store: SecretStore<P, R>,
    hardware: H,
}

impl<P: Protection, R: RandomSource, H: HardwareIdentityProvider> IdentityManager<P, R, H> {
    pub fn new(directory: impl Into<PathBuf>, protection: P, random: R, hardware: H) -> Self {
        Self {
            store: SecretStore::new(directory, protection, random),
            hardware,
        }
    }

    pub fn load_identity(&mut self) -> Result<LoadedIdentity, String> {
        let marker = self.store.directory.join(HARDWARE_IDENTITY_MARKER);
        if fs::symlink_metadata(&marker).is_ok() {
            let session = self.hardware.open().map_err(|error| {
                format!(
                    "the saved TPM-backed helper identity could not be opened; refusing to replace it: {error}"
                )
            })?;
            return Ok(LoadedIdentity {
                session,
                backend: IdentityBackend::Tpm,
                persisted: true,
                fallback_reason: None,
            });
        }

        if fs::symlink_metadata(self.store.directory.join("identity")).is_ok() {
            return self.load_dpapi(None);
        }

        match self.hardware.create() {
            Ok(session) => {
                write_hardware_marker(&marker)?;
                Ok(LoadedIdentity {
                    session,
                    backend: IdentityBackend::Tpm,
                    persisted: true,
                    fallback_reason: None,
                })
            }
            Err(HardwareIdentityError::Unavailable(reason)) => self.load_dpapi(Some(reason)),
            Err(HardwareIdentityError::Failed(reason)) => Err(format!(
                "the TPM-backed helper identity could not be initialized; refusing a replacement key: {reason}"
            )),
        }
    }

    pub fn load_board_key(&mut self) -> Vec<u8> {
        self.store.load_board_key()
    }

    pub fn save_board_key(&mut self, key: &[u8]) -> bool {
        self.store.save_board_key(key)
    }

    fn load_dpapi(&mut self, fallback_reason: Option<String>) -> Result<LoadedIdentity, String> {
        let identity = self.store.load_identity()?;
        let persisted = identity.persisted;
        Ok(LoadedIdentity {
            session: identity.into_session_identity(),
            backend: IdentityBackend::Dpapi,
            persisted,
            fallback_reason,
        })
    }
}

fn write_hardware_marker(path: &Path) -> Result<(), String> {
    let directory = path
        .parent()
        .ok_or_else(|| "the TPM identity marker has no parent directory".to_owned())?;
    fs::create_dir_all(directory).map_err(|error| {
        format!(
            "the TPM-backed helper identity was created but its marker could not be stored: {error}"
        )
    })?;
    let mut temporary = path.as_os_str().to_os_string();
    temporary.push(".new");
    let temporary = PathBuf::from(temporary);
    fs::write(&temporary, b"tpm\n").map_err(|error| {
        let _ = fs::remove_file(&temporary);
        format!(
            "the TPM-backed helper identity was created but its marker could not be stored: {error}"
        )
    })?;
    replace_file(&temporary, path).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        format!(
            "the TPM-backed helper identity was created but its marker could not be stored: {error}"
        )
    })
}

impl<P: Protection, R: RandomSource> SecretStore<P, R> {
    pub fn new(directory: impl Into<PathBuf>, protection: P, random: R) -> Self {
        Self {
            directory: directory.into(),
            protection,
            random,
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn load_identity(&mut self) -> Result<Identity, String> {
        let identity_path = self.directory.join("identity");
        if let Some(stored) = self.read_protected(&identity_path) {
            let stored = SensitiveBytes(stored);
            if stored.0.len() == PRIVATE_KEY_SIZE
                && let Ok(mut identity) = self.derive_identity(&stored.0)
            {
                identity.persisted = true;
                return Ok(identity);
            }
        }

        for _ in 0..8 {
            let mut private_key = SensitiveBytes(vec![0u8; PRIVATE_KEY_SIZE]);
            if !self.random.fill(&mut private_key.0) {
                return Err("the random source refused a helper private key".to_owned());
            }
            if let Ok(mut identity) = self.derive_identity(&private_key.0) {
                identity.persisted = self.write_protected(&identity_path, &private_key.0);
                return Ok(identity);
            }
        }
        Err("could not draw a P-256 private key".to_owned())
    }

    pub fn load_board_key(&mut self) -> Vec<u8> {
        let path = self.directory.join("board_key");
        self.read_protected(&path)
            .filter(|key| key.len() == PUBLIC_KEY_SIZE)
            .unwrap_or_default()
    }

    pub fn save_board_key(&mut self, key: &[u8]) -> bool {
        key.len() == PUBLIC_KEY_SIZE && self.write_protected(&self.directory.join("board_key"), key)
    }

    pub fn clear_board_key(&mut self) {
        let _ = fs::remove_file(self.directory.join("board_key"));
    }

    fn derive_identity(&self, private_key: &[u8]) -> Result<Identity, String> {
        let mut private = [0u8; PRIVATE_KEY_SIZE];
        private.copy_from_slice(private_key);
        let mut public_key = [0u8; PUBLIC_KEY_SIZE];
        let valid =
            unsafe { core::dh_p256_public_from_private(private.as_ptr(), public_key.as_mut_ptr()) };
        if !valid {
            wipe(&mut private);
            return Err("the helper private key is not valid for P-256".to_owned());
        }
        let mut key_id = [0u8; KEY_ID_SIZE];
        unsafe {
            core::dh_p256_key_id(public_key.as_ptr(), key_id.as_mut_ptr());
        }
        Ok(Identity {
            private_key: private,
            public_key,
            key_id,
            persisted: false,
        })
    }

    fn write_protected(&mut self, path: &Path, plain: &[u8]) -> bool {
        let Some(blob) = self.protection.protect(plain) else {
            return false;
        };
        if fs::create_dir_all(&self.directory).is_err() {
            return false;
        }
        let mut temporary = path.as_os_str().to_os_string();
        temporary.push(".new");
        let temporary = PathBuf::from(temporary);
        if fs::write(&temporary, blob).is_err() {
            let _ = fs::remove_file(&temporary);
            return false;
        }
        if replace_file(&temporary, path).is_err() {
            let _ = fs::remove_file(&temporary);
            return false;
        }
        true
    }

    fn read_protected(&mut self, path: &Path) -> Option<Vec<u8>> {
        let metadata = fs::metadata(path).ok()?;
        if metadata.len() == 0 || metadata.len() >= MAX_PROTECTED_BLOB {
            return None;
        }
        let blob = fs::read(path).ok()?;
        self.protection.unprotect(&blob)
    }
}

fn replace_file(temporary: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::iter;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };

        let temporary: Vec<u16> = temporary
            .as_os_str()
            .encode_wide()
            .chain(iter::once(0))
            .collect();
        let destination: Vec<u16> = destination
            .as_os_str()
            .encode_wide()
            .chain(iter::once(0))
            .collect();
        let replaced = unsafe {
            MoveFileExW(
                temporary.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if replaced == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(temporary, destination)
    }
}

fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe {
            ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

struct SensitiveBytes(Vec<u8>);

impl Drop for SensitiveBytes {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker_test_directory(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "deskhopplus-rs-marker-{name}-{}",
            std::process::id()
        ))
    }

    #[test]
    fn a_marker_path_without_a_parent_is_refused() {
        assert_eq!(
            write_hardware_marker(Path::new("")),
            Err("the TPM identity marker has no parent directory".to_owned())
        );
    }

    #[test]
    fn a_marker_write_failure_removes_a_partial_temporary_file() {
        let directory = marker_test_directory("write-failure");
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(directory.join("identity.new")).unwrap();

        let error = write_hardware_marker(&directory.join("identity")).unwrap_err();

        assert!(error.contains("created but its marker could not be stored"));
        assert!(directory.join("identity.new").is_dir());
        assert!(!directory.join("identity").exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_marker_replace_failure_removes_the_temporary_file() {
        let directory = marker_test_directory("replace-failure");
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(directory.join("identity")).unwrap();

        let error = write_hardware_marker(&directory.join("identity")).unwrap_err();

        assert!(error.contains("created but its marker could not be stored"));
        assert!(directory.join("identity").is_dir());
        assert!(!directory.join("identity.new").exists());
        fs::remove_dir_all(directory).unwrap();
    }
}
