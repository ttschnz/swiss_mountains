//! Decoding of the GeoTIFF files.

use std::io::Cursor;

use anyhow::{bail, ensure, Result};
use tiff::decoder::{ChunkType, Decoder, DecodingResult};
use tiff::tags::Tag;
use tiff::ColorType;

use super::Detail;

/// Heights in metres from north to south and west to east. Pixels without data are
/// NaN.
pub fn heights(bytes: &[u8], detail: Detail) -> Result<Vec<f32>> {
    let mut decoder = open(bytes, detail)?;
    let DecodingResult::F32(mut heights) = decoder.read_image()? else {
        bail!("expected 32 bit floating point values");
    };
    for height in &mut heights {
        // areas without data are marked with -9999
        if !(-1000.0..10_000.0).contains(height) {
            *height = f32::NAN;
        }
    }
    Ok(heights)
}

/// Interleaved RGB values from north to south and west to east.
pub fn image(bytes: &[u8], detail: Detail) -> Result<Vec<u8>> {
    let mut decoder = open(bytes, detail)?;
    let color = decoder.colortype()?;
    let DecodingResult::U8(mut pixels) = decoder.read_image()? else {
        bail!("expected 8 bit values");
    };
    match color {
        ColorType::RGB(8) => {}
        ColorType::YCbCr(8) => {
            for pixel in pixels.chunks_exact_mut(3) {
                pixel.copy_from_slice(&ycbcr_to_rgb(pixel[0], pixel[1], pixel[2]));
            }
        }
        other => bail!("unexpected color type {other:?}"),
    }
    Ok(pixels)
}

fn open(bytes: &[u8], detail: Detail) -> Result<Decoder<Cursor<&[u8]>>> {
    let mut decoder = Decoder::new(Cursor::new(bytes))?;
    if detail == Detail::Overview {
        decoder.next_image()?;
    }
    let width = detail.tile_width() as u32;
    let dimensions = decoder.dimensions()?;
    ensure!(
        dimensions == (width, width),
        "expected {width}x{width} pixels, found {dimensions:?}"
    );

    // Truncated images would be filled up with gray without any error.
    let (offsets, sizes) = match decoder.get_chunk_type() {
        ChunkType::Tile => (Tag::TileOffsets, Tag::TileByteCounts),
        ChunkType::Strip => (Tag::StripOffsets, Tag::StripByteCounts),
    };
    let offsets = decoder.get_tag_u64_vec(offsets)?;
    let sizes = decoder.get_tag_u64_vec(sizes)?;
    ensure!(
        offsets
            .iter()
            .zip(&sizes)
            .all(|(offset, size)| offset + size <= bytes.len() as u64),
        "the file is incomplete"
    );
    Ok(decoder)
}

/// Conversion according to ITU-R BT.601, as used by JPEG.
fn ycbcr_to_rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let y = f32::from(y);
    let cb = f32::from(cb) - 128.0;
    let cr = f32::from(cr) - 128.0;
    // the conversion with `as` saturates
    [
        (y + 1.402 * cr + 0.5) as u8,
        (y - 0.344_136 * cb - 0.714_136 * cr + 0.5) as u8,
        (y + 1.772 * cb + 0.5) as u8,
    ]
}

#[cfg(test)]
mod test {
    use super::*;

    // The start of two files near Basel, which is all that is needed to get the 4 m
    // version. Most of the tile is outside of Switzerland. The expected values
    // were determined with a different decoder (python tifffile).
    const HEIGHTS: &[u8] = include_bytes!("../../tests/data/swissalti3d_2019_2603-1259_4m.tif");
    const IMAGE: &[u8] = include_bytes!("../../tests/data/swissimage-dop10_2024_2603-1259_4m.tif");

    #[test]
    fn decodes_heights() {
        let heights = heights(HEIGHTS, Detail::Overview).unwrap();
        assert_eq!(heights.len(), 250 * 250);
        assert_eq!(heights.iter().filter(|h| h.is_nan()).count(), 57961);
        assert_eq!(heights[153 * 250 + 249], 480.7025);
        assert_eq!(heights[227 * 250 + 189], 525.1877);
        assert_eq!(heights[249 * 250 + 249], 520.64655);
    }

    #[test]
    fn decodes_image() {
        let pixels = image(IMAGE, Detail::Overview).unwrap();
        assert_eq!(pixels.len(), 250 * 250 * 3);
        for (row, column, expected) in [
            (0, 0, [116, 144, 83]),
            (10, 200, [81, 99, 75]),
            (125, 125, [35, 46, 32]),
            (249, 249, [76, 97, 66]),
        ] {
            let index = (row * 250 + column) * 3;
            for (actual, expected) in pixels[index..index + 3].iter().zip(expected) {
                // decoders are allowed to differ slightly
                assert!(actual.abs_diff(expected) <= 3, "{row}/{column}");
            }
        }
    }

    #[test]
    fn rejects_incomplete_files() {
        assert!(heights(HEIGHTS, Detail::Full).is_err());
        assert!(image(IMAGE, Detail::Full).is_err());
        assert!(heights(&HEIGHTS[..HEIGHTS.len() / 2], Detail::Overview).is_err());
        assert!(image(&IMAGE[..IMAGE.len() / 2], Detail::Overview).is_err());
        assert!(image(&IMAGE[..IMAGE.len() - 1], Detail::Overview).is_err());
        assert!(heights(b"<html>Service unavailable</html>", Detail::Overview).is_err());
        assert!(heights(b"", Detail::Overview).is_err());
        // mixing up the data sets
        assert!(heights(IMAGE, Detail::Overview).is_err());
        assert!(image(HEIGHTS, Detail::Overview).is_err());
    }

    #[test]
    fn converts_colors() {
        assert_eq!(ycbcr_to_rgb(0, 128, 128), [0, 0, 0]);
        assert_eq!(ycbcr_to_rgb(255, 128, 128), [255, 255, 255]);
        assert_eq!(ycbcr_to_rgb(76, 85, 255), [254, 0, 0]);
    }
}
