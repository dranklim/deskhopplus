// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

//! TPM-backed helper identity through the Microsoft Platform Crypto Provider.

use std::ptr;
use std::rc::Rc;

use windows_sys::Win32::Foundation::{
    NTE_BAD_DATA, NTE_BAD_KEYSET, NTE_EXISTS, NTE_NO_KEY, NTE_NOT_FOUND,
};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDH_PUBLIC_P256_MAGIC, BCRYPT_KDF_RAW_SECRET,
    MS_PLATFORM_CRYPTO_PROVIDER, NCRYPT_DO_NOT_FINALIZE_FLAG, NCRYPT_ECDH_P256_ALGORITHM,
    NCRYPT_EXPORT_POLICY_PROPERTY, NCRYPT_KEY_HANDLE, NCRYPT_PROV_HANDLE, NCRYPT_SECRET_HANDLE,
    NCryptCreatePersistedKey, NCryptDeriveKey, NCryptExportKey, NCryptFinalizeKey,
    NCryptFreeObject, NCryptImportKey, NCryptOpenKey, NCryptOpenStorageProvider,
    NCryptSecretAgreement, NCryptSetProperty,
};
use windows_sys::core::{HRESULT, PCWSTR, w};

use crate::core;
use crate::secret_store::{HardwareIdentityError, HardwareIdentityProvider};
use crate::session::Identity as SessionIdentity;

const KEY_NAME: PCWSTR = w!("deskhopplus helper identity v1");
const PUBLIC_BLOB_SIZE: usize = 72;
const P256_COORDINATE_SIZE: usize = 32;

type CngResult<T> = Result<T, HRESULT>;

pub struct TpmIdentityProvider {
    backend: Rc<dyn TpmBackend>,
}

impl TpmIdentityProvider {
    pub fn new() -> Self {
        Self {
            backend: Rc::new(CngBackend::new(Rc::new(SystemRawTpmApi))),
        }
    }

    #[cfg(test)]
    fn with_backend(backend: Rc<dyn TpmBackend>) -> Self {
        Self { backend }
    }

    fn identity_from_key(
        &self,
        provider: OwnedTpmHandle,
        key: OwnedTpmHandle,
    ) -> Result<SessionIdentity, String> {
        let public_key = self.backend.export_public(key.handle).map_err(|status| {
            format!("the TPM public key could not be exported ({})", hr(status))
        })?;
        if !unsafe { core::dh_p256_public_valid(public_key.as_ptr()) } {
            return Err("the TPM returned a public key that is not a valid P-256 point".to_owned());
        }
        let mut key_id = [0u8; 8];
        unsafe {
            core::dh_p256_key_id(public_key.as_ptr(), key_id.as_mut_ptr());
        }
        let backend = Rc::clone(&self.backend);
        let key = ArcKey { key, provider };
        Ok(SessionIdentity::from_callback(
            public_key,
            key_id,
            move |peer, shared| match backend.agree(key.provider.handle, key.key.handle, peer) {
                Ok(secret) => {
                    shared.copy_from_slice(&secret.0);
                    true
                }
                Err(_) => false,
            },
        ))
    }
}

impl Default for TpmIdentityProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl HardwareIdentityProvider for TpmIdentityProvider {
    fn create(&mut self) -> Result<SessionIdentity, HardwareIdentityError> {
        let provider = OwnedTpmHandle::new(
            Rc::clone(&self.backend),
            self.backend.open_provider().map_err(|status| {
                HardwareIdentityError::Unavailable(format!(
                    "the Microsoft Platform Crypto Provider is unavailable ({})",
                    hr(status)
                ))
            })?,
        );

        let existing = match self.backend.open_key(provider.handle) {
            Ok(key) => Some(OwnedTpmHandle::new(Rc::clone(&self.backend), key)),
            Err(status) if key_is_missing(status) => None,
            Err(status) => {
                return Err(HardwareIdentityError::Failed(format!(
                    "the existing TPM identity could not be opened ({})",
                    hr(status)
                )));
            }
        };
        if let Some(key) = existing {
            return self
                .identity_from_key(provider, key)
                .map_err(HardwareIdentityError::Failed);
        }

        let (key, created) = match self.backend.create_key(provider.handle) {
            Ok(key) => (OwnedTpmHandle::new(Rc::clone(&self.backend), key), true),
            Err(status) if status == NTE_EXISTS => match self.backend.open_key(provider.handle) {
                Ok(key) => (OwnedTpmHandle::new(Rc::clone(&self.backend), key), false),
                Err(status) => {
                    return Err(HardwareIdentityError::Failed(format!(
                        "the raced TPM identity could not be opened ({})",
                        hr(status)
                    )));
                }
            },
            Err(status) => {
                return Err(HardwareIdentityError::Unavailable(format!(
                    "the TPM identity key could not be created ({})",
                    hr(status)
                )));
            }
        };

        if created {
            self.backend
                .prepare_created_key(key.handle)
                .map_err(|status| {
                    HardwareIdentityError::Failed(format!(
                        "the TPM identity key was created but could not be finalized ({})",
                        hr(status)
                    ))
                })?;
        }
        self.identity_from_key(provider, key)
            .map_err(HardwareIdentityError::Failed)
    }

    fn open(&mut self) -> Result<SessionIdentity, String> {
        let provider = OwnedTpmHandle::new(
            Rc::clone(&self.backend),
            self.backend
                .open_provider()
                .map_err(|status| format!("the TPM provider is unavailable ({})", hr(status)))?,
        );
        let key = OwnedTpmHandle::new(
            Rc::clone(&self.backend),
            self.backend.open_key(provider.handle).map_err(|status| {
                format!("the TPM identity key is unavailable ({})", hr(status))
            })?,
        );
        self.identity_from_key(provider, key)
    }
}

fn key_is_missing(status: HRESULT) -> bool {
    status == NTE_BAD_KEYSET || status == NTE_NOT_FOUND || status == NTE_NO_KEY
}

fn hr(status: HRESULT) -> String {
    format!("0x{:08X}", status as u32)
}

fn ok<T>(status: HRESULT, value: T) -> CngResult<T> {
    if status >= 0 { Ok(value) } else { Err(status) }
}

struct ArcKey {
    key: OwnedTpmHandle,
    provider: OwnedTpmHandle,
}

struct OwnedTpmHandle {
    backend: Rc<dyn TpmBackend>,
    handle: usize,
}

impl OwnedTpmHandle {
    fn new(backend: Rc<dyn TpmBackend>, handle: usize) -> Self {
        Self { backend, handle }
    }
}

impl Drop for OwnedTpmHandle {
    fn drop(&mut self) {
        self.backend.free(self.handle);
    }
}

struct WipedSecret([u8; P256_COORDINATE_SIZE]);

impl Drop for WipedSecret {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            unsafe {
                ptr::write_volatile(byte, 0);
            }
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

trait TpmBackend {
    fn open_provider(&self) -> CngResult<NCRYPT_PROV_HANDLE>;
    fn open_key(&self, provider: NCRYPT_PROV_HANDLE) -> CngResult<NCRYPT_KEY_HANDLE>;
    fn create_key(&self, provider: NCRYPT_PROV_HANDLE) -> CngResult<NCRYPT_KEY_HANDLE>;
    fn prepare_created_key(&self, key: NCRYPT_KEY_HANDLE) -> CngResult<()>;
    fn export_public(&self, key: NCRYPT_KEY_HANDLE) -> CngResult<[u8; 64]>;
    fn agree(
        &self,
        provider: NCRYPT_PROV_HANDLE,
        private_key: NCRYPT_KEY_HANDLE,
        peer_public: &[u8; 64],
    ) -> CngResult<WipedSecret>;
    fn free(&self, handle: usize);
}

struct CngBackend {
    raw: Rc<dyn RawTpmApi>,
}

impl CngBackend {
    fn new(raw: Rc<dyn RawTpmApi>) -> Self {
        Self { raw }
    }
}

impl TpmBackend for CngBackend {
    fn open_provider(&self) -> CngResult<NCRYPT_PROV_HANDLE> {
        let (status, provider) = self.raw.open_provider();
        ok(status, provider)
    }

    fn open_key(&self, provider: NCRYPT_PROV_HANDLE) -> CngResult<NCRYPT_KEY_HANDLE> {
        let (status, key) = self.raw.open_key(provider);
        ok(status, key)
    }

    fn create_key(&self, provider: NCRYPT_PROV_HANDLE) -> CngResult<NCRYPT_KEY_HANDLE> {
        let (status, key) = self.raw.create_key(provider);
        ok(status, key)
    }

    fn prepare_created_key(&self, key: NCRYPT_KEY_HANDLE) -> CngResult<()> {
        self.raw.set_export_policy(key, 0)?;
        self.raw.finalize_key(key)
    }

    fn export_public(&self, key: NCRYPT_KEY_HANDLE) -> CngResult<[u8; 64]> {
        let mut required = 0;
        self.raw
            .export_public(key, ptr::null_mut(), &mut required)?;
        if required as usize != PUBLIC_BLOB_SIZE {
            return Err(NTE_BAD_DATA);
        }
        let mut blob = [0u8; PUBLIC_BLOB_SIZE];
        let mut written = PUBLIC_BLOB_SIZE as u32;
        self.raw
            .export_public(key, blob.as_mut_ptr(), &mut written)?;
        if written as usize != PUBLIC_BLOB_SIZE {
            return Err(NTE_BAD_DATA);
        }
        public_from_blob(&blob)
    }

    fn agree(
        &self,
        provider: NCRYPT_PROV_HANDLE,
        private_key: NCRYPT_KEY_HANDLE,
        peer_public: &[u8; 64],
    ) -> CngResult<WipedSecret> {
        if !unsafe { core::dh_p256_public_valid(peer_public.as_ptr()) } {
            return Err(NTE_BAD_DATA);
        }
        let blob = public_blob(peer_public);
        let (status, public_key) = self.raw.import_public(provider, &blob);
        ok(status, public_key)?;
        let _public_key = OwnedRawHandle::new(Rc::clone(&self.raw), public_key);
        let (status, secret) = self.raw.secret_agreement(private_key, public_key);
        ok(status, secret)?;
        let _secret = OwnedRawHandle::new(Rc::clone(&self.raw), secret);
        let mut output = WipedSecret([0u8; P256_COORDINATE_SIZE]);
        let mut written = P256_COORDINATE_SIZE as u32;
        self.raw
            .derive_secret(secret, &mut output.0, &mut written)?;
        if written as usize != P256_COORDINATE_SIZE {
            return Err(NTE_BAD_DATA);
        }
        // Raw CNG ECDH secrets are little-endian; the shared core and wire
        // vectors use the conventional big-endian X coordinate.
        output.0.reverse();
        Ok(output)
    }

    fn free(&self, handle: usize) {
        self.raw.free(handle);
    }
}

struct OwnedRawHandle {
    raw: Rc<dyn RawTpmApi>,
    handle: usize,
}

impl OwnedRawHandle {
    fn new(raw: Rc<dyn RawTpmApi>, handle: usize) -> Self {
        Self { raw, handle }
    }
}

impl Drop for OwnedRawHandle {
    fn drop(&mut self) {
        self.raw.free(self.handle);
    }
}

fn public_blob(public: &[u8; 64]) -> [u8; PUBLIC_BLOB_SIZE] {
    let mut blob = [0u8; PUBLIC_BLOB_SIZE];
    blob[..4].copy_from_slice(&BCRYPT_ECDH_PUBLIC_P256_MAGIC.to_ne_bytes());
    blob[4..8].copy_from_slice(&(P256_COORDINATE_SIZE as u32).to_ne_bytes());
    blob[8..].copy_from_slice(public);
    blob
}

fn public_from_blob(blob: &[u8; PUBLIC_BLOB_SIZE]) -> CngResult<[u8; 64]> {
    let magic = u32::from_ne_bytes(blob[..4].try_into().unwrap());
    let coordinate_size = u32::from_ne_bytes(blob[4..8].try_into().unwrap());
    if magic != BCRYPT_ECDH_PUBLIC_P256_MAGIC || coordinate_size != P256_COORDINATE_SIZE as u32 {
        return Err(NTE_BAD_DATA);
    }
    Ok(blob[8..].try_into().unwrap())
}

trait RawTpmApi {
    fn open_provider(&self) -> (HRESULT, NCRYPT_PROV_HANDLE);
    fn open_key(&self, provider: NCRYPT_PROV_HANDLE) -> (HRESULT, NCRYPT_KEY_HANDLE);
    fn create_key(&self, provider: NCRYPT_PROV_HANDLE) -> (HRESULT, NCRYPT_KEY_HANDLE);
    fn set_export_policy(&self, key: NCRYPT_KEY_HANDLE, policy: u32) -> CngResult<()>;
    fn finalize_key(&self, key: NCRYPT_KEY_HANDLE) -> CngResult<()>;
    fn export_public(
        &self,
        key: NCRYPT_KEY_HANDLE,
        output: *mut u8,
        output_size: &mut u32,
    ) -> CngResult<()>;
    fn import_public(
        &self,
        provider: NCRYPT_PROV_HANDLE,
        blob: &[u8; PUBLIC_BLOB_SIZE],
    ) -> (HRESULT, NCRYPT_KEY_HANDLE);
    fn secret_agreement(
        &self,
        private_key: NCRYPT_KEY_HANDLE,
        public_key: NCRYPT_KEY_HANDLE,
    ) -> (HRESULT, NCRYPT_SECRET_HANDLE);
    fn derive_secret(
        &self,
        secret: NCRYPT_SECRET_HANDLE,
        output: &mut [u8; P256_COORDINATE_SIZE],
        output_size: &mut u32,
    ) -> CngResult<()>;
    fn free(&self, handle: usize);
}

struct SystemRawTpmApi;

impl RawTpmApi for SystemRawTpmApi {
    fn open_provider(&self) -> (HRESULT, NCRYPT_PROV_HANDLE) {
        let mut provider = 0;
        let result =
            unsafe { NCryptOpenStorageProvider(&mut provider, MS_PLATFORM_CRYPTO_PROVIDER, 0) };
        (result, provider)
    }

    fn open_key(&self, provider: NCRYPT_PROV_HANDLE) -> (HRESULT, NCRYPT_KEY_HANDLE) {
        let mut key = 0;
        let result = unsafe { NCryptOpenKey(provider, &mut key, KEY_NAME, 0, 0) };
        (result, key)
    }

    fn create_key(&self, provider: NCRYPT_PROV_HANDLE) -> (HRESULT, NCRYPT_KEY_HANDLE) {
        let mut key = 0;
        let result = unsafe {
            NCryptCreatePersistedKey(
                provider,
                &mut key,
                NCRYPT_ECDH_P256_ALGORITHM,
                KEY_NAME,
                0,
                NCRYPT_DO_NOT_FINALIZE_FLAG,
            )
        };
        (result, key)
    }

    fn set_export_policy(&self, key: NCRYPT_KEY_HANDLE, policy: u32) -> CngResult<()> {
        let result = unsafe {
            NCryptSetProperty(
                key,
                NCRYPT_EXPORT_POLICY_PROPERTY,
                (&policy as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
                0,
            )
        };
        ok(result, ())
    }

    fn finalize_key(&self, key: NCRYPT_KEY_HANDLE) -> CngResult<()> {
        ok(unsafe { NCryptFinalizeKey(key, 0) }, ())
    }

    fn export_public(
        &self,
        key: NCRYPT_KEY_HANDLE,
        output: *mut u8,
        output_size: &mut u32,
    ) -> CngResult<()> {
        let result = unsafe {
            NCryptExportKey(
                key,
                0,
                BCRYPT_ECCPUBLIC_BLOB,
                ptr::null(),
                output,
                *output_size,
                output_size,
                0,
            )
        };
        ok(result, ())
    }

    fn import_public(
        &self,
        provider: NCRYPT_PROV_HANDLE,
        blob: &[u8; PUBLIC_BLOB_SIZE],
    ) -> (HRESULT, NCRYPT_KEY_HANDLE) {
        let mut key = 0;
        let result = unsafe {
            NCryptImportKey(
                provider,
                0,
                BCRYPT_ECCPUBLIC_BLOB,
                ptr::null(),
                &mut key,
                blob.as_ptr(),
                blob.len() as u32,
                0,
            )
        };
        (result, key)
    }

    fn secret_agreement(
        &self,
        private_key: NCRYPT_KEY_HANDLE,
        public_key: NCRYPT_KEY_HANDLE,
    ) -> (HRESULT, NCRYPT_SECRET_HANDLE) {
        let mut secret = 0;
        let result = unsafe { NCryptSecretAgreement(private_key, public_key, &mut secret, 0) };
        (result, secret)
    }

    fn derive_secret(
        &self,
        secret: NCRYPT_SECRET_HANDLE,
        output: &mut [u8; P256_COORDINATE_SIZE],
        output_size: &mut u32,
    ) -> CngResult<()> {
        let result = unsafe {
            NCryptDeriveKey(
                secret,
                BCRYPT_KDF_RAW_SECRET,
                ptr::null(),
                output.as_mut_ptr(),
                *output_size,
                output_size,
                0,
            )
        };
        ok(result, ())
    }

    fn free(&self, handle: usize) {
        unsafe {
            NCryptFreeObject(handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use windows_sys::Win32::Foundation::{NTE_DEVICE_NOT_READY, NTE_PERM};
    use windows_sys::Win32::Security::Cryptography::{
        NCRYPT_ECDH_P256_ALGORITHM, NCRYPT_EXPORT_POLICY_PROPERTY,
    };

    use super::*;
    use crate::secret_store::HardwareIdentityProvider;

    const HELPER_PRIVATE: [u8; 32] = [
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
        26, 27, 28, 29, 30, 31, 32,
    ];
    const HELPER_PUBLIC: [u8; 64] = [
        0x51, 0x5c, 0x3d, 0x6e, 0xb9, 0xe3, 0x96, 0xb9, 0x04, 0xd3, 0xfe, 0xca, 0x7f, 0x54, 0xfd,
        0xcd, 0x0c, 0xc1, 0xe9, 0x97, 0xbf, 0x37, 0x5d, 0xca, 0x51, 0x5a, 0xd0, 0xa6, 0xc3, 0xb4,
        0x03, 0x5f, 0x45, 0x36, 0xbe, 0x3a, 0x50, 0xf3, 0x18, 0xfb, 0xf9, 0xa5, 0x47, 0x59, 0x02,
        0xa2, 0x21, 0x50, 0x2b, 0xef, 0x0d, 0x57, 0xe0, 0x8c, 0x53, 0xb2, 0xcc, 0x0a, 0x56, 0xf1,
        0x7d, 0x9f, 0x93, 0x54,
    ];
    const BOARD_PUBLIC: [u8; 64] = [
        0x1f, 0x14, 0x01, 0x46, 0xbf, 0xb1, 0xb2, 0x51, 0xf8, 0x4f, 0x4d, 0xdb, 0xe0, 0xd4, 0xcd,
        0xcf, 0xd7, 0x7a, 0xfd, 0x98, 0x4a, 0x95, 0x20, 0xe3, 0x57, 0x94, 0x02, 0x1f, 0x83, 0x12,
        0xbb, 0x9e, 0xec, 0x99, 0x5a, 0x08, 0xb1, 0xfa, 0x77, 0x04, 0xdf, 0x3d, 0xcc, 0x0b, 0x50,
        0xa9, 0x66, 0x52, 0x63, 0xfb, 0x77, 0x11, 0xf9, 0x5f, 0x9f, 0x8a, 0x44, 0x9c, 0x50, 0x96,
        0xe4, 0x7c, 0x89, 0x2b,
    ];
    const SHARED_SECRET: [u8; 32] = [
        0x4f, 0xe2, 0x43, 0x90, 0x8f, 0x37, 0x8a, 0xa1, 0xc2, 0xa6, 0x95, 0x38, 0x82, 0x2e, 0x6e,
        0xd9, 0x08, 0xc3, 0x22, 0x5d, 0x86, 0x92, 0x57, 0x55, 0x07, 0xc6, 0x49, 0x90, 0x12, 0x45,
        0x15, 0x0a,
    ];

    #[derive(Default)]
    struct FakeRawState {
        provider_results: VecDeque<(HRESULT, usize)>,
        open_key_results: VecDeque<(HRESULT, usize)>,
        create_key_results: VecDeque<(HRESULT, usize)>,
        set_policy_results: VecDeque<HRESULT>,
        finalize_results: VecDeque<HRESULT>,
        export_blob: Vec<u8>,
        export_results: VecDeque<HRESULT>,
        export_sizes: VecDeque<u32>,
        import_results: VecDeque<(HRESULT, usize)>,
        secret_results: VecDeque<(HRESULT, usize)>,
        derive_results: VecDeque<HRESULT>,
        derive_output: Vec<u8>,
        derive_sizes: VecDeque<u32>,
        imported: Vec<Vec<u8>>,
        policies: Vec<(usize, u32)>,
        calls: Vec<String>,
        freed: Vec<usize>,
    }

    impl FakeRawState {
        fn fixed_vector() -> Self {
            Self {
                provider_results: VecDeque::from([(0, 11)]),
                open_key_results: VecDeque::from([(NTE_NOT_FOUND, 0)]),
                create_key_results: VecDeque::from([(0, 12)]),
                export_blob: public_blob(&HELPER_PUBLIC).to_vec(),
                import_results: VecDeque::from([(0, 13)]),
                secret_results: VecDeque::from([(0, 14)]),
                derive_output: SHARED_SECRET.into_iter().rev().collect(),
                ..Self::default()
            }
        }
    }

    fn result<T>(queue: &mut VecDeque<HRESULT>, value: T) -> CngResult<T> {
        let status = queue.pop_front().unwrap_or(0);
        ok(status, value)
    }

    struct FakeRawTpmApi {
        state: Rc<RefCell<FakeRawState>>,
    }

    impl RawTpmApi for FakeRawTpmApi {
        fn open_provider(&self) -> (HRESULT, NCRYPT_PROV_HANDLE) {
            let mut state = self.state.borrow_mut();
            state.calls.push("open-provider".to_owned());
            state.provider_results.pop_front().unwrap_or((0, 11))
        }

        fn open_key(&self, provider: NCRYPT_PROV_HANDLE) -> (HRESULT, NCRYPT_KEY_HANDLE) {
            let mut state = self.state.borrow_mut();
            state.calls.push(format!("open-key:{provider}"));
            state
                .open_key_results
                .pop_front()
                .unwrap_or((NTE_NOT_FOUND, 0))
        }

        fn create_key(&self, provider: NCRYPT_PROV_HANDLE) -> (HRESULT, NCRYPT_KEY_HANDLE) {
            let mut state = self.state.borrow_mut();
            state.calls.push(format!("create-key:{provider}"));
            state.create_key_results.pop_front().unwrap_or((0, 12))
        }

        fn set_export_policy(&self, key: NCRYPT_KEY_HANDLE, policy: u32) -> CngResult<()> {
            let mut state = self.state.borrow_mut();
            state.calls.push(format!("set-export:{key}:{policy}"));
            state.policies.push((key, policy));
            result(&mut state.set_policy_results, ())
        }

        fn finalize_key(&self, key: NCRYPT_KEY_HANDLE) -> CngResult<()> {
            let mut state = self.state.borrow_mut();
            state.calls.push(format!("finalize:{key}"));
            result(&mut state.finalize_results, ())
        }

        fn export_public(
            &self,
            key: NCRYPT_KEY_HANDLE,
            output: *mut u8,
            output_size: &mut u32,
        ) -> CngResult<()> {
            let mut state = self.state.borrow_mut();
            state.calls.push(format!("export:{key}"));
            result(&mut state.export_results, ())?;
            let reported = state
                .export_sizes
                .pop_front()
                .unwrap_or(state.export_blob.len() as u32);
            if !output.is_null() {
                let capacity = (*output_size).min(state.export_blob.len() as u32) as usize;
                unsafe {
                    ptr::copy_nonoverlapping(state.export_blob.as_ptr(), output, capacity);
                }
            }
            *output_size = reported;
            Ok(())
        }

        fn import_public(
            &self,
            provider: NCRYPT_PROV_HANDLE,
            blob: &[u8; PUBLIC_BLOB_SIZE],
        ) -> (HRESULT, NCRYPT_KEY_HANDLE) {
            let mut state = self.state.borrow_mut();
            state.calls.push(format!("import:{provider}"));
            state.imported.push(blob.to_vec());
            state.import_results.pop_front().unwrap_or((0, 13))
        }

        fn secret_agreement(
            &self,
            private_key: NCRYPT_KEY_HANDLE,
            public_key: NCRYPT_KEY_HANDLE,
        ) -> (HRESULT, NCRYPT_SECRET_HANDLE) {
            let mut state = self.state.borrow_mut();
            state
                .calls
                .push(format!("secret:{private_key}:{public_key}"));
            state.secret_results.pop_front().unwrap_or((0, 14))
        }

        fn derive_secret(
            &self,
            secret: NCRYPT_SECRET_HANDLE,
            output: &mut [u8; P256_COORDINATE_SIZE],
            output_size: &mut u32,
        ) -> CngResult<()> {
            let mut state = self.state.borrow_mut();
            state.calls.push(format!("derive:{secret}"));
            result(&mut state.derive_results, ())?;
            let capacity = output.len().min(state.derive_output.len());
            output[..capacity].copy_from_slice(&state.derive_output[..capacity]);
            *output_size = state
                .derive_sizes
                .pop_front()
                .unwrap_or(state.derive_output.len() as u32);
            Ok(())
        }

        fn free(&self, handle: usize) {
            let mut state = self.state.borrow_mut();
            state.calls.push(format!("free:{handle}"));
            state.freed.push(handle);
        }
    }

    fn provider_with(state: FakeRawState) -> (TpmIdentityProvider, Rc<RefCell<FakeRawState>>) {
        let state = Rc::new(RefCell::new(state));
        (
            TpmIdentityProvider::with_backend(Rc::new(CngBackend::new(Rc::new(FakeRawTpmApi {
                state: Rc::clone(&state),
            })))),
            state,
        )
    }

    #[test]
    fn default_provider_constructs_the_system_backend_without_touching_the_tpm() {
        let _provider = TpmIdentityProvider::default();
    }

    #[test]
    fn fixed_vector_uses_non_exportable_p256_key_and_raw_x_coordinate() {
        let (mut provider, state) = provider_with(FakeRawState::fixed_vector());
        let mut identity = provider.create().unwrap();

        assert_eq!(identity.public_key, HELPER_PUBLIC);
        assert_eq!(state.borrow().policies, [(12, 0)]);

        let mut shared = [0u8; 32];
        assert!(identity.ecdh(&BOARD_PUBLIC, &mut shared));
        assert_eq!(shared, SHARED_SECRET);
        {
            let state = state.borrow();
            let imported = state.imported.first().unwrap();
            assert_eq!(
                u32::from_ne_bytes(imported[..4].try_into().unwrap()),
                BCRYPT_ECDH_PUBLIC_P256_MAGIC
            );
            assert_eq!(u32::from_ne_bytes(imported[4..8].try_into().unwrap()), 32);
            assert_eq!(&imported[8..], &BOARD_PUBLIC);
        }
        let mut core_shared = [0u8; 32];
        assert!(unsafe {
            core::dh_p256_ecdh(
                HELPER_PRIVATE.as_ptr(),
                BOARD_PUBLIC.as_ptr(),
                core_shared.as_mut_ptr(),
            )
        });
        assert_eq!(core_shared, SHARED_SECRET);
        drop(identity);
        assert!(state.borrow().freed.contains(&11));
        assert!(state.borrow().freed.contains(&12));
        assert!(state.borrow().freed.contains(&13));
        assert!(state.borrow().freed.contains(&14));
    }

    #[test]
    fn creation_restores_an_existing_provider_key_without_overwriting_it() {
        let mut fake = FakeRawState::fixed_vector();
        fake.open_key_results = VecDeque::from([(0, 12)]);
        fake.create_key_results.clear();
        let (mut provider, state) = provider_with(fake);

        let identity = provider.create().unwrap();

        assert_eq!(identity.public_key, HELPER_PUBLIC);
        assert!(
            state
                .borrow()
                .calls
                .iter()
                .all(|call| !call.starts_with("create-key"))
        );
        assert!(
            !state
                .borrow()
                .calls
                .iter()
                .any(|call| call.starts_with("finalize"))
        );
    }

    #[test]
    fn opening_a_recorded_provider_key_uses_only_the_existing_tpm_identity() {
        let mut fake = FakeRawState::fixed_vector();
        fake.open_key_results = VecDeque::from([(0, 12)]);
        fake.create_key_results.clear();
        let (mut provider, state) = provider_with(fake);

        let mut identity = HardwareIdentityProvider::open(&mut provider).unwrap();

        assert_eq!(identity.public_key, HELPER_PUBLIC);
        let mut shared = [0u8; 32];
        assert!(identity.ecdh(&BOARD_PUBLIC, &mut shared));
        assert_eq!(shared, SHARED_SECRET);
        assert!(
            state
                .borrow()
                .calls
                .iter()
                .all(|call| !call.starts_with("create-key"))
        );
        assert!(state.borrow().freed.contains(&13));
        assert!(state.borrow().freed.contains(&14));
    }

    #[test]
    fn provider_and_creation_absence_are_unavailable_but_open_failures_are_fatal() {
        let mut fake = FakeRawState::fixed_vector();
        fake.provider_results = VecDeque::from([(NTE_DEVICE_NOT_READY, 0)]);
        let (mut provider, _) = provider_with(fake);
        assert!(matches!(
            HardwareIdentityProvider::create(&mut provider),
            Err(HardwareIdentityError::Unavailable(_))
        ));

        let mut fake = FakeRawState::fixed_vector();
        fake.create_key_results = VecDeque::from([(NTE_DEVICE_NOT_READY, 0)]);
        let (mut provider, _) = provider_with(fake);
        assert!(matches!(
            HardwareIdentityProvider::create(&mut provider),
            Err(HardwareIdentityError::Unavailable(_))
        ));

        let mut fake = FakeRawState::fixed_vector();
        fake.open_key_results = VecDeque::from([(NTE_PERM, 0)]);
        let (mut provider, state) = provider_with(fake);
        assert!(matches!(
            HardwareIdentityProvider::create(&mut provider),
            Err(HardwareIdentityError::Failed(_))
        ));
        assert!(
            !state
                .borrow()
                .calls
                .iter()
                .any(|call| call.starts_with("create-key"))
        );
    }

    #[test]
    fn an_existing_key_race_is_opened_without_being_recreated_or_overwritten() {
        let mut fake = FakeRawState::fixed_vector();
        fake.open_key_results = VecDeque::from([(NTE_NOT_FOUND, 0), (0, 12)]);
        fake.create_key_results = VecDeque::from([(NTE_EXISTS, 0)]);
        let (mut provider, state) = provider_with(fake);

        let identity = provider.create().unwrap();

        assert_eq!(identity.public_key, HELPER_PUBLIC);
        assert_eq!(
            state
                .borrow()
                .calls
                .iter()
                .filter(|call| call.starts_with("open-key"))
                .count(),
            2
        );
        assert!(
            !state
                .borrow()
                .calls
                .iter()
                .any(|call| call.starts_with("finalize"))
        );

        let mut failed_race = FakeRawState::fixed_vector();
        failed_race.open_key_results = VecDeque::from([(NTE_NOT_FOUND, 0)]);
        failed_race.create_key_results = VecDeque::from([(NTE_EXISTS, 0)]);
        let (mut provider, state) = provider_with(failed_race);
        let error = HardwareIdentityProvider::create(&mut provider).unwrap_err();
        assert!(matches!(error, HardwareIdentityError::Failed(_)));
        assert!(state.borrow().freed.contains(&11));
    }

    #[test]
    fn failures_after_key_creation_or_open_are_fatal_and_release_handles() {
        for failure in ["policy", "finalize", "export"] {
            let mut fake = FakeRawState::fixed_vector();
            match failure {
                "policy" => fake.set_policy_results.push_back(NTE_PERM),
                "finalize" => fake.finalize_results.push_back(NTE_PERM),
                "export" => fake.export_results.push_back(NTE_PERM),
                _ => unreachable!(),
            }
            let (mut provider, state) = provider_with(fake);
            assert!(matches!(
                HardwareIdentityProvider::create(&mut provider),
                Err(HardwareIdentityError::Failed(_))
            ));
            assert!(state.borrow().freed.contains(&11));
            assert!(state.borrow().freed.contains(&12));
        }

        let mut fake = FakeRawState::fixed_vector();
        fake.open_key_results = VecDeque::from([(0, 12)]);
        fake.export_results.push_back(NTE_PERM);
        let (mut provider, state) = provider_with(fake);
        let error = HardwareIdentityProvider::open(&mut provider).unwrap_err();
        assert!(error.contains("public key could not be exported"));
        assert!(state.borrow().freed.contains(&11));
        assert!(state.borrow().freed.contains(&12));

        let mut no_provider = FakeRawState::fixed_vector();
        no_provider.provider_results = VecDeque::from([(NTE_PERM, 0)]);
        let (mut provider, state) = provider_with(no_provider);
        let error = HardwareIdentityProvider::open(&mut provider).unwrap_err();
        assert!(error.contains("TPM provider is unavailable"));
        assert!(state.borrow().freed.is_empty());

        let mut no_key = FakeRawState::fixed_vector();
        no_key.open_key_results = VecDeque::from([(NTE_PERM, 0)]);
        let (mut provider, state) = provider_with(no_key);
        let error = HardwareIdentityProvider::open(&mut provider).unwrap_err();
        assert!(error.contains("TPM identity key is unavailable"));
        assert!(state.borrow().freed.contains(&11));
    }

    #[test]
    fn malformed_cng_public_blobs_and_ecdh_failures_are_refused_without_leaks() {
        for variant in [
            "size",
            "second_export",
            "written",
            "magic",
            "coordinate",
            "point",
        ] {
            let mut fake = FakeRawState::fixed_vector();
            match variant {
                "size" => fake.export_sizes.push_back(71),
                "second_export" => fake.export_results.extend([0, NTE_PERM]),
                "written" => {
                    fake.export_sizes.extend([72, 71]);
                }
                "magic" => fake.export_blob[0] ^= 0xFF,
                "coordinate" => {
                    let length = u32::from_ne_bytes(fake.export_blob[4..8].try_into().unwrap());
                    fake.export_blob[4..8].copy_from_slice(&(length + 1).to_ne_bytes());
                }
                "point" => fake.export_blob[8..].fill(0),
                _ => unreachable!(),
            }
            let (mut provider, state) = provider_with(fake);
            assert!(matches!(
                HardwareIdentityProvider::create(&mut provider),
                Err(HardwareIdentityError::Failed(_))
            ));
            assert!(state.borrow().freed.contains(&11));
            assert!(state.borrow().freed.contains(&12));
        }

        for failure in ["import", "secret", "derive", "length"] {
            let mut fake = FakeRawState::fixed_vector();
            match failure {
                "import" => fake.import_results = VecDeque::from([(NTE_PERM, 0)]),
                "secret" => fake.secret_results = VecDeque::from([(NTE_PERM, 0)]),
                "derive" => fake.derive_results.push_back(NTE_PERM),
                "length" => fake.derive_sizes.push_back(31),
                _ => unreachable!(),
            }
            let (mut provider, state) = provider_with(fake);
            let mut identity = provider.create().unwrap();
            let mut shared = [0u8; 32];
            assert!(!identity.ecdh(&BOARD_PUBLIC, &mut shared));
            assert!(state.borrow().freed.contains(&13) == (failure != "import"));
            assert!(state.borrow().freed.contains(&14) == matches!(failure, "derive" | "length"));
        }

        let (mut provider, state) = provider_with(FakeRawState::fixed_vector());
        let mut identity = provider.create().unwrap();
        let mut shared = [0u8; 32];
        assert!(!identity.ecdh(&[0; 64], &mut shared));
        assert!(state.borrow().imported.is_empty());
    }

    #[test]
    fn cng_status_and_blob_helpers_cover_success_and_failure_values() {
        assert_eq!(hr(NTE_PERM), "0x80090010");
        assert!(ok(0, ()).is_ok());
        assert_eq!(ok(NTE_PERM, ()).unwrap_err(), NTE_PERM);
        assert!(key_is_missing(NTE_BAD_KEYSET));
        assert!(key_is_missing(NTE_NOT_FOUND));
        assert!(key_is_missing(NTE_NO_KEY));
        assert!(!key_is_missing(NTE_PERM));
        assert!(public_from_blob(&public_blob(&HELPER_PUBLIC)).is_ok());
    }

    #[test]
    fn system_raw_adapter_executes_every_native_boundary_without_assuming_a_tpm() {
        let raw = SystemRawTpmApi;
        let (_, provider) = raw.open_provider();
        raw.free(provider);
        let (_, key) = raw.open_key(0);
        let (_, created) = raw.create_key(0);
        let _ = raw.set_export_policy(created, 0);
        let _ = raw.finalize_key(created);
        let mut size = 0;
        let _ = raw.export_public(created, ptr::null_mut(), &mut size);
        let blob = public_blob(&BOARD_PUBLIC);
        let (_, imported) = raw.import_public(0, &blob);
        let (_, secret) = raw.secret_agreement(created, imported);
        let mut shared = [0u8; 32];
        let mut shared_size = 32;
        let _ = raw.derive_secret(secret, &mut shared, &mut shared_size);
        raw.free(secret);
        raw.free(imported);
        raw.free(created);
        raw.free(key);
        assert_eq!(NCRYPT_ECDH_P256_ALGORITHM, w!("ECDH_P256"));
        assert_eq!(NCRYPT_EXPORT_POLICY_PROPERTY, w!("Export Policy"));
    }
}
