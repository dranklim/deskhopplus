// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Text and picture representations carried together in one transfer.

use crate::core::{
    self, DH_BUNDLE_PART_PNG, DH_BUNDLE_PART_TEXT, DH_BUNDLE_PARTS_MAX, DhBundle, DhBundlePart,
};

pub const PART_TEXT: u8 = DH_BUNDLE_PART_TEXT;
pub const PART_PNG: u8 = DH_BUNDLE_PART_PNG;
pub const PARTS_MAX: usize = DH_BUNDLE_PARTS_MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BundlePart<'a> {
    pub kind: u8,
    pub bytes: &'a [u8],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnedBundlePart {
    pub kind: u8,
    pub bytes: Vec<u8>,
}

pub fn pack(parts: &[BundlePart<'_>]) -> Option<Vec<u8>> {
    if parts.is_empty() || parts.len() > PARTS_MAX {
        return None;
    }
    let mut raw = Vec::with_capacity(parts.len());
    for part in parts {
        raw.push(DhBundlePart {
            kind: part.kind,
            bytes: part.bytes.as_ptr(),
            len: u32::try_from(part.bytes.len()).ok()?,
        });
    }
    let len = unsafe { core::dh_bundle_packed_len(raw.as_ptr(), raw.len() as u8) };
    if len == 0 {
        return None;
    }
    let mut packed = vec![0u8; len];
    let written =
        unsafe { core::dh_bundle_pack(raw.as_ptr(), raw.len() as u8, packed.as_mut_ptr(), len) };
    if written != len {
        return None;
    }
    Some(packed)
}

pub fn unpack(payload: &[u8]) -> Option<Vec<OwnedBundlePart>> {
    let mut bundle = DhBundle::default();
    let unpacked = unsafe { core::dh_bundle_unpack(payload.as_ptr(), payload.len(), &mut bundle) };
    if !unpacked {
        return None;
    }

    let mut parts = Vec::with_capacity(bundle.count as usize);
    for part in &bundle.parts[..bundle.count as usize] {
        if part.bytes.is_null() && part.len != 0 {
            return None;
        }
        let bytes = if part.len == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(part.bytes, part.len as usize) }.to_vec()
        };
        parts.push(OwnedBundlePart {
            kind: part.kind,
            bytes,
        });
    }
    Some(parts)
}
