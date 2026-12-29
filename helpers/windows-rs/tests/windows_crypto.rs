// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};

use deskhop_helper::clip::AeadProvider;
use deskhop_helper::secret_store::{Protection, RandomSource};
use deskhop_helper::windows_adapters::{BcryptRandom, CngAeadProvider, DpapiProtection};

#[test]
fn dpapi_bcrypt_and_cng_match_the_box_crypto_contract() {
    let mut random = BcryptRandom;
    let mut bytes = [0u8; 32];
    assert!(random.fill(&mut bytes));
    assert_ne!(bytes, [0u8; 32]);

    let mut dpapi = DpapiProtection;
    let protected = dpapi.protect(b"private helper material").unwrap();
    assert_ne!(protected, b"private helper material");
    assert_eq!(
        dpapi.unprotect(&protected).unwrap(),
        b"private helper material"
    );

    let key = [0x11; 32];
    let nonce = [0x22; 12];
    let aad = b"clipboard-header";
    let plaintext = b"sealed clipboard bytes";

    let mut cng = CngAeadProvider::new().expect("CNG refused AES-GCM");
    let mut ciphertext = vec![0; plaintext.len()];
    let mut tag = [0; 16];
    assert!(cng.seal(&key, &nonce, aad, plaintext, &mut ciphertext, &mut tag));

    let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
    let reference = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .unwrap();
    assert_eq!(ciphertext, reference[..plaintext.len()]);
    assert_eq!(tag, reference[plaintext.len()..]);

    let mut opened = vec![0; plaintext.len()];
    assert!(cng.open(&key, &nonce, aad, &ciphertext, &tag, &mut opened));
    assert_eq!(opened, plaintext);

    tag[0] ^= 1;
    assert!(!cng.open(&key, &nonce, aad, &ciphertext, &tag, &mut opened));
    assert_eq!(opened, vec![0; plaintext.len()]);
}
