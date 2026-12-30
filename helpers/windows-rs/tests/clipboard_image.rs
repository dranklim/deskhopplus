// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::clipboard_image::{
    capture_clipboard_image, clipboard_image_representations, dib_to_png, png_to_dib, png_to_dibv5,
};
use deskhop_helper::clipboard_logic::ImageFormat;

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

fn encoded_png(color: png::ColorType, pixels: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    let mut encoder = png::Encoder::new(&mut output, 2, 1);
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(pixels).unwrap();
    writer.finish().unwrap();
    output
}

#[test]
fn capture_uses_the_selected_representation_and_rejects_unavailable_formats() {
    let png = encoded_png(png::ColorType::Rgb, &[1, 2, 3, 4, 5, 6]);
    assert_eq!(
        capture_clipboard_image(ImageFormat::Png, &png).as_deref(),
        Some(png.as_slice())
    );
    assert!(capture_clipboard_image(ImageFormat::Dib, &dibv5(1, 1, 0, 0, &[1, 2, 3, 4])).is_some());
    assert!(capture_clipboard_image(ImageFormat::DibV5, &[]).is_none());
    assert!(capture_clipboard_image(ImageFormat::Bitmap, &png).is_none());
    assert!(capture_clipboard_image(ImageFormat::None, &png).is_none());
}

#[test]
fn rgb_grayscale_and_alpha_pngs_round_trip_to_windows_dib_pixels() {
    let cases: [(&[u8], png::ColorType, &[u8]); 3] = [
        (
            &[1, 2, 3, 4, 5, 6],
            png::ColorType::Rgb,
            &[3, 2, 1, 255, 6, 5, 4, 255],
        ),
        (
            &[9, 8, 7, 6],
            png::ColorType::GrayscaleAlpha,
            &[9, 9, 9, 8, 7, 7, 7, 6],
        ),
        (
            &[9, 7],
            png::ColorType::Grayscale,
            &[9, 9, 9, 255, 7, 7, 7, 255],
        ),
    ];
    for (source, color, expected) in cases {
        let png = encoded_png(color, source);
        let dib = png_to_dibv5(&png).expect("the PNG color type must convert");
        assert_eq!(&dib[BITMAPV5HEADER_SIZE..], expected);
    }
}

#[test]
fn malformed_dibs_are_refused_without_panicking() {
    assert!(dib_to_png(&[]).is_none());
    assert!(dib_to_png(&[0; BITMAPINFOHEADER_SIZE]).is_none());
    assert!(png_to_dibv5(&[]).is_none());
    assert!(png_to_dibv5(b"not a png").is_none());
    assert!(png_to_dib(b"not a png").is_none());

    let mut bad = vec![0u8; BITMAPINFOHEADER_SIZE];
    put_u16(&mut bad, 12, 1);
    put_u16(&mut bad, 14, 24);
    put_u32(&mut bad, 0, 40);
    put_u32(&mut bad, 4, 1);
    put_u32(&mut bad, 8, 1);
    assert!(dib_to_png(&bad).is_none(), "missing pixel bytes");

    let mut bitfields = bad.clone();
    put_u16(&mut bitfields, 14, 32);
    put_u32(&mut bitfields, 16, 3);
    assert!(dib_to_png(&bitfields).is_none(), "missing channel masks");

    let mut invalid_reserved_header = bad.clone();
    put_u32(&mut invalid_reserved_header, 8, 1);
    put_u32(&mut invalid_reserved_header, 0, 32);
    assert!(dib_to_png(&invalid_reserved_header).is_none());

    let valid = dibv5(1, 1, 0, 0, &[9, 8, 7, 6]);
    let mut wrong_planes = valid.clone();
    put_u16(&mut wrong_planes, 12, 2);
    assert!(dib_to_png(&wrong_planes).is_none());
    let mut wrong_depth = valid.clone();
    put_u16(&mut wrong_depth, 14, 16);
    assert!(dib_to_png(&wrong_depth).is_none());
    let mut wrong_compression = valid;
    put_u32(&mut wrong_compression, 16, 9);
    assert!(dib_to_png(&wrong_compression).is_none());

    let mut compressed_24_bit = wrong_compression;
    put_u16(&mut compressed_24_bit, 14, 24);
    put_u32(&mut compressed_24_bit, 16, 3);
    assert!(
        dib_to_png(&compressed_24_bit).is_none(),
        "BI_BITFIELDS requires 32-bit pixels"
    );
}

#[test]
fn legacy_bitfield_masks_are_applied_and_an_absent_alpha_channel_is_opaque() {
    let mut source = vec![0u8; BITMAPINFOHEADER_SIZE + 12 + 4];
    put_u32(&mut source, 0, BITMAPINFOHEADER_SIZE as u32);
    put_u32(&mut source, 4, 1);
    put_u32(&mut source, 8, 1);
    put_u16(&mut source, 12, 1);
    put_u16(&mut source, 14, 32);
    put_u32(&mut source, 16, 3);
    put_u32(&mut source, 40, 0x00ff_0000);
    put_u32(&mut source, 44, 0x0000_ff00);
    put_u32(&mut source, 48, 0x0000_00ff);
    source[52..].copy_from_slice(&[10, 20, 30, 0]);

    let png = dib_to_png(&source).expect("legacy bitfield DIB must decode");
    let published = png_to_dibv5(&png).expect("decoded pixels must publish as DIBv5");
    assert_eq!(&published[BITMAPV5HEADER_SIZE..], &[10, 20, 30, 255]);
}
