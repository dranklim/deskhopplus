// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::fw_image::{
    FW_IMAGE_BASE, FW_IMAGE_PAGE, FW_IMAGE_PAGES, FW_IMAGE_SIZE, FW_UF2_FAMILY_RP2040,
    fw_image_crc32, fw_image_load, fw_image_version,
};

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn make_uf2(pages: usize) -> Vec<u8> {
    let mut file = vec![0; pages * 512];
    for block in 0..pages {
        let at = block * 512;
        put_u32(&mut file, at, 0x0A32_4655);
        put_u32(&mut file, at + 4, 0x9E5D_5157);
        put_u32(&mut file, at + 8, 0x0000_2000);
        put_u32(
            &mut file,
            at + 12,
            FW_IMAGE_BASE + (block as u32) * FW_IMAGE_PAGE,
        );
        put_u32(&mut file, at + 16, FW_IMAGE_PAGE);
        put_u32(&mut file, at + 20, block as u32);
        put_u32(&mut file, at + 24, pages as u32);
        put_u32(&mut file, at + 28, FW_UF2_FAMILY_RP2040);
        for index in 0..FW_IMAGE_PAGE as usize {
            file[at + 32 + index] = ((block as u32 * 7 + index as u32) & 0xff) as u8;
        }
        put_u32(&mut file, at + 508, 0x0AB1_6F30);
    }
    file
}

#[test]
fn a_whole_uf2_becomes_the_image_page_for_page() {
    let file = make_uf2(FW_IMAGE_PAGES as usize);
    let image = fw_image_load(&file).expect("a whole UF2 was refused");
    assert_eq!(image.len(), FW_IMAGE_SIZE as usize);
    assert_eq!(image[300 * FW_IMAGE_PAGE as usize], (300 * 7) as u8);
    assert_eq!(
        image[300 * FW_IMAGE_PAGE as usize + 255],
        ((300 * 7 + 255) & 0xff) as u8
    );
    assert_ne!(fw_image_crc32(&image), 0);
}

#[test]
fn uf2_blocks_may_arrive_in_any_order() {
    let file = make_uf2(FW_IMAGE_PAGES as usize);
    let mut shuffled = file.clone();
    for byte in 0..512 {
        shuffled.swap(3 * 512 + byte, 900 * 512 + byte);
    }
    assert_eq!(fw_image_load(&file), fw_image_load(&shuffled));
}

#[test]
fn the_image_metadata_names_its_version() {
    let mut image = vec![0; FW_IMAGE_SIZE as usize];
    let offset = FW_IMAGE_SIZE as usize - 4096;
    put_u32(&mut image, offset, 0xf00d);
    image[offset + 4] = 0x52;
    image[offset + 5] = 0x04;
    let version = fw_image_version(&image);
    assert!(version.found);
    assert_eq!(version.version, 1106);
    assert!(!fw_image_version(&image[..offset]).found);
}

#[test]
fn malformed_uf2_files_are_refused_with_specific_reasons() {
    assert!(fw_image_load(&[]).unwrap_err().contains("512-byte blocks"));
    assert!(
        fw_image_load(&vec![0; 600])
            .unwrap_err()
            .contains("512-byte blocks")
    );

    let mut file = make_uf2(FW_IMAGE_PAGES as usize);
    file[0] = 0;
    assert!(
        fw_image_load(&file)
            .unwrap_err()
            .contains("not a UF2 block")
    );

    let mut file = make_uf2(FW_IMAGE_PAGES as usize);
    put_u32(&mut file, 28, 0xe48b_ff59);
    assert!(fw_image_load(&file).unwrap_err().contains("family"));

    let mut file = make_uf2(FW_IMAGE_PAGES as usize);
    put_u32(&mut file, 20, FW_IMAGE_PAGES);
    assert!(fw_image_load(&file).unwrap_err().contains("past the"));

    let mut file = make_uf2(FW_IMAGE_PAGES as usize);
    put_u32(&mut file, 12, FW_IMAGE_BASE + 5 * FW_IMAGE_PAGE);
    assert!(fw_image_load(&file).unwrap_err().contains("belongs at"));

    let file = make_uf2(1000);
    assert!(fw_image_load(&file).unwrap_err().contains("stops at page"));

    let mut file = make_uf2(FW_IMAGE_PAGES as usize);
    put_u32(&mut file, 8, 0);
    assert_eq!(fw_image_load(&file).unwrap().len(), FW_IMAGE_SIZE as usize);

    let mut file = make_uf2(FW_IMAGE_PAGES as usize);
    let first = file[..512].to_vec();
    file[4 * 512..5 * 512].copy_from_slice(&first);
    put_u32(&mut file, 4 * 512 + 12, FW_IMAGE_BASE);
    put_u32(&mut file, 4 * 512 + 20, 0);
    assert!(fw_image_load(&file).unwrap_err().contains("twice"));

    let mut file = make_uf2(FW_IMAGE_PAGES as usize);
    put_u32(&mut file, 16, 128);
    assert!(
        fw_image_load(&file)
            .unwrap_err()
            .contains("bytes; the board's pages")
    );

    let too_many = make_uf2(FW_IMAGE_PAGES as usize + 1);
    assert!(
        fw_image_load(&too_many)
            .unwrap_err()
            .contains("the board's image")
    );
    assert_eq!(fw_image_crc32(&[0; 16]), 0);
    assert!(!fw_image_version(&[0; 16]).found);
}
