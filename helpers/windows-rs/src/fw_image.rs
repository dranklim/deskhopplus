// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use crate::core;

pub const FW_IMAGE_SIZE: u32 = 256 * 1024;
pub const FW_IMAGE_PAGE: u32 = 256;
pub const FW_IMAGE_PAGES: u32 = FW_IMAGE_SIZE / FW_IMAGE_PAGE;
pub const FW_IMAGE_BASE: u32 = 0x1000_0000;
pub const FW_UF2_FAMILY_RP2040: u32 = 0xe48b_ff56;
pub const FW_IMAGE_METADATA_OFFSET: u32 = FW_IMAGE_SIZE - 4096;
pub const FW_IMAGE_METADATA_MAGIC: u32 = 0xf00d;

const UF2_BLOCK_SIZE: usize = 512;
const UF2_PAYLOAD_OFFSET: usize = 32;
const UF2_PAYLOAD_SIZE: usize = 256;
const UF2_MAGIC_START_0: u32 = 0x0A32_4655;
const UF2_MAGIC_START_1: u32 = 0x9E5D_5157;
const UF2_MAGIC_END: u32 = 0x0AB1_6F30;
const UF2_FLAG_FAMILY_ID: u32 = 0x0000_2000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FwImageVersion {
    pub found: bool,
    pub version: u16,
}

pub fn fw_image_load(uf2: &[u8]) -> Result<Vec<u8>, String> {
    if uf2.is_empty() || !uf2.len().is_multiple_of(UF2_BLOCK_SIZE) {
        return Err("not a .uf2: the file is not a whole number of 512-byte blocks".to_owned());
    }
    let blocks = uf2.len() / UF2_BLOCK_SIZE;
    if blocks > FW_IMAGE_PAGES as usize {
        return Err(format!(
            "the file carries {blocks} blocks; the board's image is {FW_IMAGE_PAGES}"
        ));
    }

    let mut image = vec![0; FW_IMAGE_SIZE as usize];
    let mut seen = vec![false; FW_IMAGE_PAGES as usize];
    for index in 0..blocks {
        let block = &uf2[index * UF2_BLOCK_SIZE..(index + 1) * UF2_BLOCK_SIZE];
        if read_u32(block, 0) != UF2_MAGIC_START_0
            || read_u32(block, 4) != UF2_MAGIC_START_1
            || read_u32(block, UF2_BLOCK_SIZE - 4) != UF2_MAGIC_END
        {
            return Err(format!("block {index} is not a UF2 block"));
        }

        let flags = read_u32(block, 8);
        let target = read_u32(block, 12);
        let payload = read_u32(block, 16);
        let block_number = read_u32(block, 20);
        if flags & UF2_FLAG_FAMILY_ID != 0 {
            let family = read_u32(block, 28);
            if family != FW_UF2_FAMILY_RP2040 {
                return Err(format!("block {index} names another chip family"));
            }
        }
        if payload != UF2_PAYLOAD_SIZE as u32 {
            return Err(format!(
                "block {index} carries {payload} bytes; the board's pages are {UF2_PAYLOAD_SIZE}"
            ));
        }
        if block_number >= FW_IMAGE_PAGES {
            return Err(format!(
                "block {index} is page {block_number}, past the {FW_IMAGE_PAGES} the image has"
            ));
        }
        let expected_target = FW_IMAGE_BASE + block_number * FW_IMAGE_PAGE;
        if target != expected_target {
            return Err(format!(
                "block {index} says it belongs at 0x{target}; the board would write it at 0x{expected_target}"
            ));
        }
        if seen[block_number as usize] {
            return Err(format!("page {block_number} arrives twice"));
        }
        seen[block_number as usize] = true;
        let destination = block_number as usize * FW_IMAGE_PAGE as usize;
        image[destination..destination + UF2_PAYLOAD_SIZE]
            .copy_from_slice(&block[UF2_PAYLOAD_OFFSET..UF2_PAYLOAD_OFFSET + UF2_PAYLOAD_SIZE]);
    }

    if let Some(page) = seen.iter().position(|present| !present) {
        return Err(format!(
            "the file stops at page {page} of {FW_IMAGE_PAGES}; an image has to be whole"
        ));
    }
    Ok(image)
}

pub fn fw_image_crc32(image: &[u8]) -> u32 {
    if image.len() < FW_IMAGE_SIZE as usize {
        return 0;
    }
    unsafe { core::dh_crc32(image.as_ptr(), (FW_IMAGE_SIZE - 4096) as usize) }
}

pub fn fw_image_version(image: &[u8]) -> FwImageVersion {
    if image.len() < FW_IMAGE_SIZE as usize {
        return FwImageVersion::default();
    }
    let offset = FW_IMAGE_METADATA_OFFSET as usize;
    if read_u32(image, offset) != FW_IMAGE_METADATA_MAGIC {
        return FwImageVersion::default();
    }
    FwImageVersion {
        found: true,
        version: u16::from_le_bytes([image[offset + 4], image[offset + 5]]),
    }
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}
