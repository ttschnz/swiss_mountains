//! Encoding of WebP images and animations.

use anyhow::{anyhow, Context, Result};
use webp::{Encoder, WebPConfig};

/// Compression effort from 0 to 6. Higher values take much longer, and result in files
/// that are only a few percent smaller.
const METHOD: i32 = 4;

/// Compresses an RGB image. The quality goes from 0 to 100.
pub fn encode(pixels: &[u8], width: usize, height: usize, quality: f32) -> Result<Vec<u8>> {
    assert_eq!(pixels.len(), width * height * 3);
    let mut config = WebPConfig::new().map_err(|()| anyhow!("incompatible libwebp"))?;
    config.quality = quality;
    config.method = METHOD;
    let image = Encoder::from_rgb(pixels, width as u32, height as u32)
        .encode_advanced(&config)
        .map_err(|error| anyhow!("could not encode an image: {error:?}"))?;
    Ok(image.to_vec())
}

/// Combines images of the same size, as returned by [encode], to an endless animation.
///
/// The encoder of libwebp can do this too, but it processes one image after the other. It
/// looks for parts that did not change, of which there are none if everything moves.
///
/// Specification: <https://developers.google.com/speed/webp/docs/riff_container>
pub fn animation(
    images: &[Vec<u8>],
    width: usize,
    height: usize,
    milliseconds: u32,
) -> Result<Vec<u8>> {
    let u24 = |value: usize| [value as u8, (value >> 8) as u8, (value >> 16) as u8];
    let mut content = b"WEBP".to_vec();

    let mut header = vec![0b10, 0, 0, 0]; // it is an animation
    header.extend(u24(width - 1));
    header.extend(u24(height - 1));
    write_chunk(&mut content, b"VP8X", &header);
    // background color (not used, as images cover everything) and number of repetitions
    write_chunk(&mut content, b"ANIM", &[0; 6]);

    for image in images {
        // every image consists of a file header followed by one chunk with the data
        let data = image
            .strip_prefix(b"RIFF")
            .and_then(|image| image.get(4..))
            .and_then(|image| image.strip_prefix(b"WEBP"))
            .filter(|data| data.starts_with(b"VP8 "))
            .context("not a simple WebP image")?;
        let mut frame = vec![0; 6]; // position
        frame.extend(u24(width - 1));
        frame.extend(u24(height - 1));
        frame.extend(u24(milliseconds as usize));
        frame.push(0b10); // overwrite the previous frame
        frame.extend(data);
        write_chunk(&mut content, b"ANMF", &frame);
    }

    let mut file = vec![];
    write_chunk(&mut file, b"RIFF", &content);
    Ok(file)
}

fn write_chunk(target: &mut Vec<u8>, name: &[u8; 4], content: &[u8]) {
    target.extend(name);
    target.extend((content.len() as u32).to_le_bytes());
    target.extend(content);
    // chunks always start at an even position
    if content.len() % 2 == 1 {
        target.push(0);
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use webp::{AnimDecoder, Decoder};

    const COLORS: [[u8; 3]; 3] = [[200, 30, 40], [30, 180, 50], [20, 60, 220]];

    fn image(color: [u8; 3], width: usize, height: usize) -> Vec<u8> {
        encode(&color.repeat(width * height), width, height, 90.0).unwrap()
    }

    fn assert_similar(actual: &[u8], expected: [u8; 3]) {
        for (actual, expected) in actual.iter().zip(expected) {
            assert!(actual.abs_diff(expected) < 8, "{actual} != {expected}");
        }
    }

    #[test]
    fn encodes_images() {
        let image = Decoder::new(&image(COLORS[0], 33, 17)).decode().unwrap();
        assert_eq!((image.width(), image.height()), (33, 17));
        assert_similar(&image[..3], COLORS[0]);
    }

    #[test]
    fn combines_images_to_an_animation() {
        let (width, height) = (321, 123);
        let images = COLORS.map(|color| image(color, width, height));
        let animation = animation(&images, width, height, 70).unwrap();
        // the size in the header does not include the header itself
        let size = u32::from_le_bytes(animation[4..8].try_into().unwrap());
        assert_eq!(size as usize + 8, animation.len());

        let decoded = AnimDecoder::new(&animation).decode().unwrap();
        assert_eq!(decoded.loop_count, 0, "it should be endless");
        assert_eq!(decoded.len(), COLORS.len());
        for (index, color) in COLORS.into_iter().enumerate() {
            let frame = decoded.get_frame(index).unwrap();
            assert_eq!(frame.width(), width as u32);
            assert_eq!(frame.height(), height as u32);
            // the time at which it ends
            assert_eq!(frame.get_time_ms(), 70 * (index as i32 + 1));
            assert_similar(frame.get_image(), color);
            let last = frame.get_image().len() - 4;
            assert_similar(&frame.get_image()[last..], color);
        }
    }

    #[test]
    fn rejects_other_files() {
        assert!(animation(&[b"GIF89a".to_vec()], 1, 1, 100).is_err());
        assert!(animation(&[b"RIFF".to_vec()], 1, 1, 100).is_err());
    }
}
