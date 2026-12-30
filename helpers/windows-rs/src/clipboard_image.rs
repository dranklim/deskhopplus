// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Native DIB conversion and PNG publication for Windows clipboard images.

use std::io::{Cursor, Write};

use png::{BitDepth, ColorType, PixelDimensions, Transformations, Unit};

use crate::clipboard_logic::ImageFormat;

const BITMAPINFOHEADER_SIZE: usize = 40;
const BITMAPV5HEADER_SIZE: usize = 124;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const LCS_SRGB: u32 = 0x7352_4742;
const LCS_GM_IMAGES: u32 = 4;

#[derive(Default)]
struct Pixels {
    width: u32,
    height: u32,
    ppm_x: i32,
    ppm_y: i32,
    bgra: Vec<u8>,
}

pub struct ClipboardImageRepresentations {
    pub png: Vec<u8>,
    pub dibv5: Vec<u8>,
    pub dib: Vec<u8>,
}

pub fn capture_clipboard_image(format: ImageFormat, bytes: &[u8]) -> Option<Vec<u8>> {
    match format {
        ImageFormat::Png => Some(bytes.to_vec()),
        ImageFormat::DibV5 | ImageFormat::Dib => dib_to_png(bytes),
        ImageFormat::Bitmap | ImageFormat::None => None,
    }
}

pub fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    let pixels = decode_dib(dib)?;
    encode_png(&pixels)
}

pub fn png_to_dibv5(png: &[u8]) -> Option<Vec<u8>> {
    let pixels = decode_png(png)?;
    Some(encode_dibv5(&pixels))
}

pub fn png_to_dib(png: &[u8]) -> Option<Vec<u8>> {
    let pixels = decode_png(png)?;
    Some(encode_dib(&pixels))
}

pub fn clipboard_image_representations(png: &[u8]) -> ClipboardImageRepresentations {
    ClipboardImageRepresentations {
        png: png.to_vec(),
        dibv5: png_to_dibv5(png).unwrap_or_default(),
        dib: png_to_dib(png).unwrap_or_default(),
    }
}

fn decode_dib(dib: &[u8]) -> Option<Pixels> {
    if dib.len() < BITMAPINFOHEADER_SIZE {
        return None;
    }
    let header_size = get_u32(dib, 0) as usize;
    let width = get_i32(dib, 4);
    let raw_height = get_i32(dib, 8);
    let planes = get_u16(dib, 12);
    let bit_count = get_u16(dib, 14);
    let compression = get_u32(dib, 16);
    if header_size < BITMAPINFOHEADER_SIZE
        || header_size > dib.len()
        || width <= 0
        || raw_height == 0
        || raw_height == i32::MIN
        || planes != 1
        || !matches!(bit_count, 24 | 32)
    {
        return None;
    }

    let mut red_mask = 0x00ff_0000;
    let mut green_mask = 0x0000_ff00;
    let mut blue_mask = 0x0000_00ff;
    let mut alpha_mask = 0;
    let mut pixel_offset = header_size;
    if compression == BI_BITFIELDS {
        if bit_count != 32 {
            return None;
        }
        if header_size >= BITMAPV5HEADER_SIZE {
            red_mask = get_u32(dib, 40);
            green_mask = get_u32(dib, 44);
            blue_mask = get_u32(dib, 48);
            alpha_mask = get_u32(dib, 52);
        } else {
            if dib.len().saturating_sub(pixel_offset) < 12 {
                return None;
            }
            red_mask = get_u32(dib, pixel_offset);
            green_mask = get_u32(dib, pixel_offset + 4);
            blue_mask = get_u32(dib, pixel_offset + 8);
            pixel_offset += 12;
        }
    } else if compression != BI_RGB {
        return None;
    }

    let width = width as usize;
    let height = raw_height.unsigned_abs() as usize;
    let source_stride = (width as u64 * u64::from(bit_count)).div_ceil(32) * 4;
    let source_bytes = source_stride * height as u64;
    if pixel_offset > dib.len() || source_bytes > (dib.len() - pixel_offset) as u64 {
        return None;
    }
    let source_stride = source_stride as usize;
    let output_bytes = width * height * 4;
    let mut bgra = vec![0u8; output_bytes];
    let top_down = raw_height < 0;
    for y in 0..height {
        let source_y = if top_down { y } else { height - 1 - y };
        let source = &dib[pixel_offset + source_stride * source_y..][..source_stride];
        let destination = &mut bgra[width * 4 * y..width * 4 * (y + 1)];
        for x in 0..width {
            let output = &mut destination[x * 4..x * 4 + 4];
            if bit_count == 24 {
                output[0] = source[x * 3];
                output[1] = source[x * 3 + 1];
                output[2] = source[x * 3 + 2];
                output[3] = 255;
            } else {
                let pixel = get_u32(source, x * 4);
                output[0] = masked_channel(pixel, blue_mask, 0);
                output[1] = masked_channel(pixel, green_mask, 0);
                output[2] = masked_channel(pixel, red_mask, 0);
                output[3] = masked_channel(pixel, alpha_mask, 255);
            }
        }
    }

    Some(Pixels {
        width: width as u32,
        height: height as u32,
        ppm_x: get_i32(dib, 24),
        ppm_y: get_i32(dib, 28),
        bgra,
    })
}

fn encode_png(pixels: &Pixels) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    encode_png_to(pixels, &mut output)?;
    Some(output)
}

fn encode_png_to<W: Write>(pixels: &Pixels, output: &mut W) -> Option<()> {
    let mut rgba = Vec::with_capacity(pixels.bgra.len());
    for pixel in pixels.bgra.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }

    let mut encoder = png::Encoder::new(output, pixels.width, pixels.height);
    encoder.set_color(ColorType::Rgba);
    encoder.set_depth(BitDepth::Eight);
    if pixels.ppm_x > 0 && pixels.ppm_y > 0 {
        encoder.set_pixel_dims(Some(PixelDimensions {
            xppu: pixels.ppm_x as u32,
            yppu: pixels.ppm_y as u32,
            unit: Unit::Meter,
        }));
    }
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&rgba).ok()?;
    writer.finish().ok()?;
    Some(())
}

fn decode_png(png: &[u8]) -> Option<Pixels> {
    if png.is_empty() {
        return None;
    }
    let mut decoder = png::Decoder::new(Cursor::new(png));
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let pixel_dims = reader.info().pixel_dims;
    let output_size = reader
        .output_buffer_size()
        .expect("png::Reader validated its output buffer size");
    let mut source = vec![0u8; output_size];
    let frame = reader.next_frame(&mut source).ok()?;
    source.truncate(frame.buffer_size());

    finish_png_decode(
        frame.color_type,
        frame.bit_depth,
        &source,
        frame.width,
        frame.height,
        pixel_dims,
    )
}

fn finish_png_decode(
    color_type: ColorType,
    bit_depth: BitDepth,
    source: &[u8],
    width: u32,
    height: u32,
    pixel_dims: Option<PixelDimensions>,
) -> Option<Pixels> {
    let bgra = png_pixels_to_bgra(color_type, bit_depth, source, width, height)?;
    let (ppm_x, ppm_y) = pixel_dims
        .filter(|dims| dims.unit == Unit::Meter)
        .map(|dims| {
            (
                i32::try_from(dims.xppu).unwrap_or(i32::MAX),
                i32::try_from(dims.yppu).unwrap_or(i32::MAX),
            )
        })
        .unwrap_or((0, 0));
    Some(Pixels {
        width,
        height,
        ppm_x,
        ppm_y,
        bgra,
    })
}

fn png_pixels_to_bgra(
    color_type: ColorType,
    bit_depth: BitDepth,
    source: &[u8],
    width: u32,
    height: u32,
) -> Option<Vec<u8>> {
    let output_bytes = usize::try_from(u128::from(width) * u128::from(height) * 4).ok()?;
    let mut bgra = Vec::with_capacity(output_bytes);
    match (color_type, bit_depth) {
        (ColorType::Rgba, BitDepth::Eight) => {
            for pixel in source.as_chunks::<4>().0 {
                bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
            }
        }
        (ColorType::Rgb, BitDepth::Eight) => {
            for pixel in source.as_chunks::<3>().0 {
                bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
            }
        }
        (ColorType::GrayscaleAlpha, BitDepth::Eight) => {
            for pixel in source.as_chunks::<2>().0 {
                bgra.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
            }
        }
        (ColorType::Grayscale, BitDepth::Eight) => {
            for gray in source {
                bgra.extend_from_slice(&[*gray, *gray, *gray, 255]);
            }
        }
        _ => return None,
    }
    if bgra.len() != output_bytes {
        return None;
    }
    Some(bgra)
}

fn encode_dibv5(pixels: &Pixels) -> Vec<u8> {
    let mut output = vec![0u8; BITMAPV5HEADER_SIZE + pixels.bgra.len()];
    put_u32(&mut output, 0, BITMAPV5HEADER_SIZE as u32);
    put_i32(&mut output, 4, pixels.width as i32);
    put_i32(&mut output, 8, -(pixels.height as i32));
    put_u16(&mut output, 12, 1);
    put_u16(&mut output, 14, 32);
    put_u32(&mut output, 16, BI_BITFIELDS);
    put_u32(&mut output, 20, pixels.bgra.len() as u32);
    put_i32(&mut output, 24, pixels.ppm_x);
    put_i32(&mut output, 28, pixels.ppm_y);
    put_u32(&mut output, 40, 0x00ff_0000);
    put_u32(&mut output, 44, 0x0000_ff00);
    put_u32(&mut output, 48, 0x0000_00ff);
    put_u32(&mut output, 52, 0xff00_0000);
    put_u32(&mut output, 56, LCS_SRGB);
    put_u32(&mut output, 108, LCS_GM_IMAGES);
    output[BITMAPV5HEADER_SIZE..].copy_from_slice(&pixels.bgra);
    output
}

fn encode_dib(pixels: &Pixels) -> Vec<u8> {
    let mut output = vec![0u8; BITMAPINFOHEADER_SIZE + pixels.bgra.len()];
    put_u32(&mut output, 0, BITMAPINFOHEADER_SIZE as u32);
    put_i32(&mut output, 4, pixels.width as i32);
    put_i32(&mut output, 8, -(pixels.height as i32));
    put_u16(&mut output, 12, 1);
    put_u16(&mut output, 14, 32);
    put_u32(&mut output, 16, BI_RGB);
    put_u32(&mut output, 20, pixels.bgra.len() as u32);
    put_i32(&mut output, 24, pixels.ppm_x);
    put_i32(&mut output, 28, pixels.ppm_y);
    output[BITMAPINFOHEADER_SIZE..].copy_from_slice(&pixels.bgra);
    output
}

fn masked_channel(pixel: u32, mask: u32, absent: u8) -> u8 {
    if mask == 0 {
        return absent;
    }
    let shift = mask.trailing_zeros();
    let value_mask = mask >> shift;
    let value = (pixel & mask) >> shift;
    ((u64::from(value) * 255 + u64::from(value_mask) / 2) / u64::from(value_mask)) as u8
}

fn get_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn get_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn get_i32(bytes: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_i32(bytes: &mut [u8], offset: usize, value: i32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Write};

    struct FailingWriter {
        writes_left: usize,
        fail_flush: bool,
    }

    impl Write for FailingWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.writes_left == 0 {
                Err(io::Error::other("synthetic write failure"))
            } else {
                self.writes_left -= 1;
                Ok(bytes.len())
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            if self.fail_flush {
                Err(io::Error::other("synthetic flush failure"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn a_successful_writer_flush_is_accepted() {
        let mut writer = FailingWriter {
            writes_left: 0,
            fail_flush: false,
        };
        writer.flush().expect("the successful writer must flush");
    }

    #[test]
    fn png_pixel_conversion_refuses_unsupported_or_truncated_frames() {
        assert!(
            finish_png_decode(ColorType::Indexed, BitDepth::Eight, &[1, 2, 3], 1, 1, None)
                .is_none()
        );
        assert!(
            finish_png_decode(ColorType::Rgba, BitDepth::Eight, &[1, 2, 3], 1, 1, None).is_none()
        );
        assert!(
            png_pixels_to_bgra(ColorType::Rgba, BitDepth::Eight, &[], u32::MAX, u32::MAX).is_none()
        );

        let mut encoded = Vec::new();
        let mut encoder = png::Encoder::new(&mut encoded, 1, 1);
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[1, 2, 3, 4]).unwrap();
        writer.finish().unwrap();
        assert!(decode_png(&encoded[..encoded.len() - 13]).is_none());
    }

    #[test]
    fn png_encoding_propagates_writer_errors_at_each_publication_stage() {
        let pixels = Pixels {
            width: 1,
            height: 1,
            ppm_x: 0,
            ppm_y: 0,
            bgra: vec![1, 2, 3, 4],
        };

        for writes_left in [0, 5, 9] {
            assert!(
                encode_png_to(
                    &pixels,
                    &mut FailingWriter {
                        writes_left,
                        fail_flush: false,
                    },
                )
                .is_none(),
                "writer exhausted after {writes_left} writes"
            );
        }
        assert!(
            encode_png_to(
                &pixels,
                &mut FailingWriter {
                    writes_left: usize::MAX,
                    fail_flush: true,
                },
            )
            .is_none()
        );

        let mut encoded = Vec::new();
        assert!(encode_png_to(&pixels, &mut encoded).is_some());
        assert!(!encoded.is_empty());
    }

    #[test]
    fn png_encoding_refuses_a_pixel_buffer_that_does_not_match_its_dimensions() {
        let malformed = Pixels {
            width: 2,
            height: 1,
            ppm_x: 0,
            ppm_y: 0,
            bgra: vec![1, 2, 3, 4],
        };

        assert!(encode_png(&malformed).is_none());
    }
}
