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
    pack_with(&CoreBundleFfi, parts)
}

fn pack_with(ffi: &impl BundleFfi, parts: &[BundlePart<'_>]) -> Option<Vec<u8>> {
    if parts.is_empty() || parts.len() > PARTS_MAX {
        return None;
    }
    let mut raw = Vec::with_capacity(parts.len());
    for part in parts {
        raw.push(DhBundlePart {
            kind: part.kind,
            bytes: part.bytes.as_ptr(),
            len: ffi.checked_len(part.bytes.len())?,
        });
    }
    let len = ffi.packed_len(&raw);
    if len == 0 {
        return None;
    }
    let mut packed = vec![0u8; len];
    if ffi.pack(&raw, &mut packed) != len {
        return None;
    }
    Some(packed)
}

pub fn unpack(payload: &[u8]) -> Option<Vec<OwnedBundlePart>> {
    unpack_with(&CoreBundleFfi, payload)
}

fn unpack_with(ffi: &impl BundleFfi, payload: &[u8]) -> Option<Vec<OwnedBundlePart>> {
    let mut bundle = DhBundle::default();
    if !ffi.unpack(payload, &mut bundle) {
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

trait BundleFfi {
    fn checked_len(&self, len: usize) -> Option<u32> {
        u32::try_from(len).ok()
    }

    fn packed_len(&self, parts: &[DhBundlePart]) -> usize;
    fn pack(&self, parts: &[DhBundlePart], output: &mut [u8]) -> usize;
    fn unpack(&self, payload: &[u8], output: &mut DhBundle) -> bool;
}

struct CoreBundleFfi;

impl BundleFfi for CoreBundleFfi {
    fn packed_len(&self, parts: &[DhBundlePart]) -> usize {
        unsafe { core::dh_bundle_packed_len(parts.as_ptr(), parts.len() as u8) }
    }

    fn pack(&self, parts: &[DhBundlePart], output: &mut [u8]) -> usize {
        unsafe {
            core::dh_bundle_pack(
                parts.as_ptr(),
                parts.len() as u8,
                output.as_mut_ptr(),
                output.len(),
            )
        }
    }

    fn unpack(&self, payload: &[u8], output: &mut DhBundle) -> bool {
        unsafe { core::dh_bundle_unpack(payload.as_ptr(), payload.len(), output) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ScriptedBundleFfi {
        reject_length: bool,
        packed_len: usize,
        written: usize,
        unpacked: bool,
        null_part: bool,
    }

    impl BundleFfi for ScriptedBundleFfi {
        fn checked_len(&self, len: usize) -> Option<u32> {
            (!self.reject_length)
                .then(|| u32::try_from(len).ok())
                .flatten()
        }

        fn packed_len(&self, _parts: &[DhBundlePart]) -> usize {
            self.packed_len
        }

        fn pack(&self, _parts: &[DhBundlePart], _output: &mut [u8]) -> usize {
            self.written
        }

        fn unpack(&self, _payload: &[u8], output: &mut DhBundle) -> bool {
            if self.unpacked {
                output.count = 1;
                output.parts[0] = DhBundlePart {
                    kind: PART_TEXT,
                    bytes: if self.null_part {
                        std::ptr::null()
                    } else {
                        b"x".as_ptr()
                    },
                    len: 1,
                };
            }
            self.unpacked
        }
    }

    #[test]
    fn a_part_length_beyond_the_wire_field_is_refused() {
        let part = [BundlePart {
            kind: PART_TEXT,
            bytes: b"x",
        }];
        assert_eq!(
            pack_with(
                &ScriptedBundleFfi {
                    reject_length: true,
                    packed_len: 0,
                    written: 0,
                    unpacked: false,
                    null_part: false,
                },
                &part,
            ),
            None
        );
    }

    #[test]
    fn impossible_bundle_ffi_failures_never_publish_partial_output() {
        let part = [BundlePart {
            kind: PART_TEXT,
            bytes: b"x",
        }];
        assert_eq!(
            pack_with(
                &ScriptedBundleFfi {
                    reject_length: false,
                    packed_len: 0,
                    written: 0,
                    unpacked: false,
                    null_part: false,
                },
                &part,
            ),
            None
        );
        assert_eq!(
            pack_with(
                &ScriptedBundleFfi {
                    reject_length: false,
                    packed_len: 5,
                    written: 4,
                    unpacked: false,
                    null_part: false,
                },
                &part,
            ),
            None
        );
        assert_eq!(
            unpack_with(
                &ScriptedBundleFfi {
                    reject_length: false,
                    packed_len: 0,
                    written: 0,
                    unpacked: true,
                    null_part: true,
                },
                &[],
            ),
            None
        );
        assert_eq!(
            unpack_with(
                &ScriptedBundleFfi {
                    reject_length: false,
                    packed_len: 0,
                    written: 0,
                    unpacked: true,
                    null_part: false,
                },
                &[],
            ),
            Some(vec![OwnedBundlePart {
                kind: PART_TEXT,
                bytes: b"x".to_vec(),
            }])
        );
        assert_eq!(
            unpack_with(
                &ScriptedBundleFfi {
                    reject_length: false,
                    packed_len: 0,
                    written: 0,
                    unpacked: false,
                    null_part: false,
                },
                &[],
            ),
            None
        );
    }
}
