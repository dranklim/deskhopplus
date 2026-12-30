// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Protected helper identity and pinned board key storage.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr;

use crate::core;

pub const PRIVATE_KEY_SIZE: usize = 32;
pub const PUBLIC_KEY_SIZE: usize = 64;
pub const KEY_ID_SIZE: usize = 8;
const MAX_PROTECTED_BLOB: u64 = 64 * 1024;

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

pub struct SecretStore<P, R> {
    directory: PathBuf,
    protection: P,
    random: R,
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
