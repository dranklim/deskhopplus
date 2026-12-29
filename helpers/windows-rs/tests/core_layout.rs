// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::mem::{offset_of, size_of};

use deskhop_helper::core::{
    CoreContract, DH_BUILD_RELEASE, DH_HELPER_FRAME_MAX, DH_HELPER_OUTPUTS_MAX,
    DH_HELPER_OUTPUTS_SIZE, DH_HELPER_SIZE, DH_OS_WINDOWS, DhHelper, DhHelperIdentity,
    DhHelperOutput, DhHelperOutputs,
};

#[test]
fn opaque_core_storage_matches_the_c_layout() {
    let c = CoreContract::read();

    assert_eq!(DH_HELPER_SIZE, c.helper_size);
    assert_eq!(DH_HELPER_OUTPUTS_SIZE, c.outputs_size);
    assert_eq!(size_of::<DhHelper>(), c.helper_size);
    assert_eq!(size_of::<DhHelperIdentity>(), c.identity_size);
    assert_eq!(size_of::<DhHelperOutput>(), c.output_size);
    assert_eq!(size_of::<DhHelperOutputs>(), c.outputs_size);
    assert!(c.pair_size <= 512);
    assert!(c.session_size <= 4096);
    assert!(c.seal_tx_size <= 256);
    assert!(c.seal_rx_size <= 256);
    assert!(c.xfer_size <= 65_536);
    assert_eq!(
        offset_of!(DhHelperIdentity, public_key),
        c.identity_public_key_offset
    );
    assert_eq!(offset_of!(DhHelperIdentity, os), c.identity_os_offset);
    assert_eq!(offset_of!(DhHelperIdentity, ecdh), c.identity_ecdh_offset);
    assert_eq!(offset_of!(DhHelperOutput, bytes), c.output_bytes_offset);
    assert_eq!(offset_of!(DhHelperOutput, len), c.output_len_offset);
}

#[test]
fn rust_constants_match_the_shared_c_contract() {
    let c = CoreContract::read();

    assert_eq!(DH_OS_WINDOWS, c.os_windows);
    assert_eq!(DH_BUILD_RELEASE, c.build_release);
    assert_eq!(DH_HELPER_FRAME_MAX, usize::from(c.helper_frame_max));
    assert_eq!(DH_HELPER_OUTPUTS_MAX, usize::from(c.helper_outputs_max));
    assert_eq!(c.protocol_version, 8);
    assert_eq!(c.session_channel_count, 2);
    assert_eq!(
        deskhop_helper::core::DH_SEAL_EXCHANGE_LEN,
        usize::from(c.seal_exchange_len)
    );
    assert_eq!(c.frame_max_payload, 4096);
    assert_eq!(c.auth_prefix_len, 24);
}
