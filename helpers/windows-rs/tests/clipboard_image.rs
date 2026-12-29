// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::clipboard_image::{
    clipboard_image_representations, dib_to_png, png_to_dib, png_to_dibv5,
};

const BITMAPINFOHEADER_SIZE: usize = 40;
const BITMAPV5HEADER_SIZE: usize = 124;

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn get_i32(bytes: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn get_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn dibv5(width: i32, height: i32, ppm_x: i32, ppm_y: i32, top_down_bgra: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0u8; BITMAPV5HEADER_SIZE + top_down_bgra.len()];
    put_u32(&mut bytes, 0, BITMAPV5HEADER_SIZE as u32);
    put_u32(&mut bytes, 4, width as u32);
    put_u32(&mut bytes, 8, (-height) as u32);
    put_u16(&mut bytes, 12, 1);
    put_u16(&mut bytes, 14, 32);
    put_u32(&mut bytes, 16, 3);
    put_u32(&mut bytes, 20, top_down_bgra.len() as u32);
    put_u32(&mut bytes, 24, ppm_x as u32);
    put_u32(&mut bytes, 28, ppm_y as u32);
    put_u32(&mut bytes, 40, 0x00ff0000);
    put_u32(&mut bytes, 44, 0x0000ff00);
    put_u32(&mut bytes, 48, 0x000000ff);
    put_u32(&mut bytes, 52, 0xff000000);
    put_u32(&mut bytes, 56, 0x73524742);
    put_u32(&mut bytes, 108, 4);
    bytes[BITMAPV5HEADER_SIZE..].copy_from_slice(top_down_bgra);
    bytes
}

#[test]
fn dibv5_round_trip_keeps_alpha_dimensions_and_resolution() {
    let pixels = vec![
        30, 20, 10, 40, 70, 60, 50, 128, 110, 100, 90, 200, 3, 2, 1, 255, 6, 5, 4, 17, 9, 8, 7, 0,
    ];
    let source = dibv5(3, 2, 11_811, 5_906, &pixels);
    let png = dib_to_png(&source).expect("valid DIBv5 must encode");
    let round_trip = png_to_dibv5(&png).expect("PNG must publish DIBv5");

    assert_eq!(round_trip.len(), BITMAPV5HEADER_SIZE + pixels.len());
    assert_eq!(get_i32(&round_trip, 4), 3);
    assert_eq!(get_i32(&round_trip, 8), -2);
    assert_eq!(get_u32(&round_trip, 40), 0x00ff0000);
    assert_eq!(get_u32(&round_trip, 52), 0xff000000);
    let ppm_x = get_u32(&round_trip, 24);
    let ppm_y = get_u32(&round_trip, 28);
    assert!((11_810..=11_812).contains(&ppm_x));
    assert!((5_905..=5_907).contains(&ppm_y));
    assert_eq!(&round_trip[BITMAPV5HEADER_SIZE..], pixels);
}

#[test]
fn bottom_up_24_bit_dib_keeps_visual_row_order() {
    let mut source = vec![0u8; BITMAPINFOHEADER_SIZE + 16];
    put_u32(&mut source, 0, BITMAPINFOHEADER_SIZE as u32);
    put_u32(&mut source, 4, 2);
    put_u32(&mut source, 8, 2);
    put_u16(&mut source, 12, 1);
    put_u16(&mut source, 14, 24);
    put_u32(&mut source, 20, 16);
    source[40..].copy_from_slice(&[
        90, 80, 70, 120, 110, 100, 0, 0, 30, 20, 10, 60, 50, 40, 0, 0,
    ]);

    let round_trip = png_to_dibv5(&dib_to_png(&source).unwrap()).unwrap();
    assert_eq!(round_trip.len(), BITMAPV5HEADER_SIZE + 16);
    assert_eq!(
        &round_trip[BITMAPV5HEADER_SIZE..],
        &[
            30, 20, 10, 255, 60, 50, 40, 255, 90, 80, 70, 255, 120, 110, 100, 255,
        ]
    );
}

#[test]
fn publication_preserves_png_and_builds_both_dib_representations() {
    let source = dibv5(1, 1, 3_780, 3_780, &[33, 22, 11, 77]);
    let png = dib_to_png(&source).unwrap();
    let representations = clipboard_image_representations(&png);

    assert_eq!(representations.png, png);
    assert_eq!(get_u32(&representations.dibv5, 0), 124);
    assert_eq!(get_i32(&representations.dibv5, 4), 1);
    assert_eq!(get_i32(&representations.dibv5, 8), -1);
    assert_eq!(get_u32(&representations.dib, 0), 40);
    assert_eq!(get_i32(&representations.dib, 4), 1);
    assert_eq!(get_i32(&representations.dib, 8), -1);
    assert_eq!(&representations.dib[40..], &[33, 22, 11, 77]);
    assert!(png_to_dib(&png).is_some());
    assert_eq!(get_u32(&representations.dibv5, 40), 0x00ff0000);
    assert_eq!(get_u32(&representations.dib, 16), 0);
}
