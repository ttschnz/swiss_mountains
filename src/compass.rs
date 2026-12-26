//! The compass in the corner of a picture. It shows where the north is on a map whose top is
//! where the camera looks to.
//!
//! The viewer (`viewer/viewer.js`) puts one that looks the same on top of the terrain. The
//! unit of all shapes is the radius of the compass.

use crate::camera::View;

/// Diameter and distance from the edges of the picture, relative to its width.
const SIZE: f32 = 0.09;
const MARGIN: f32 = 0.02;

type Color = [u8; 3];
const BACKGROUND: Color = [13, 27, 42];
const BACKGROUND_OPACITY: f32 = 0.45;
const NORTH: Color = [232, 64, 47];
const SOUTH: Color = [255, 255, 255];

/// The needle consists of two triangles with the same base.
const BASE: f32 = -0.17;
const NORTH_TIP: f32 = 0.42;
const SOUTH_TIP: f32 = -0.76;
const HALF_WIDTH: f32 = 0.2;

/// The letter N in front of the needle, which always stands upright.
const LETTER_POSITION: f32 = 0.68;
/// From the center to the middle of its lines.
const LETTER_SIZE: [f32; 2] = [0.11, 0.15];
const HALF_LINE_WIDTH: f32 = 0.045;

/// Samples per pixel, horizontally and vertically.
const SAMPLES: usize = 4;

/// Draws the compass in the upper right corner. `pixels` are the RGB values of the picture.
pub fn draw(pixels: &mut [u8], width: usize, view: &View) {
    let radius = SIZE / 2.0 * width as f32;
    let center = [
        (1.0 - MARGIN) * width as f32 - radius,
        MARGIN * width as f32 + radius,
    ];
    let north = view.north();
    let range = |center: f32| (center - radius) as usize..(center + radius).ceil() as usize;
    for row in range(center[1]) {
        for column in range(center[0]) {
            let index = 3 * (row * width + column);
            // the picture can be so flat that there is not enough space
            let Some(pixel) = pixels.get_mut(index..index + 3) else {
                return;
            };
            let old = [pixel[0], pixel[1], pixel[2]];
            let mut sum = [0.0; 3];
            for sample in 0..SAMPLES * SAMPLES {
                let offset = |index: usize| (index as f32 + 0.5) / SAMPLES as f32;
                let x = (column as f32 + offset(sample % SAMPLES) - center[0]) / radius;
                let y = (center[1] - row as f32 - offset(sample / SAMPLES)) / radius;
                let (color, opacity) = color_at([x, y], north);
                for i in 0..3 {
                    sum[i] += mix(old[i].into(), color[i].into(), opacity);
                }
            }
            for (value, sum) in pixel.iter_mut().zip(sum) {
                *value = (sum / (SAMPLES * SAMPLES) as f32).round() as u8;
            }
        }
    }
}

/// The color and the opacity at a position relative to the center.
fn color_at([x, y]: [f32; 2], [north_x, north_y]: [f32; 2]) -> (Color, f32) {
    let north = x * north_x + y * north_y;
    let east = x * north_y - y * north_x;
    let (tip, color) = if north > BASE {
        (NORTH_TIP, NORTH)
    } else {
        (SOUTH_TIP, SOUTH)
    };
    let is_needle = east.abs() < HALF_WIDTH * (tip - north) / (tip - BASE);

    if is_needle {
        (color, 1.0)
    } else if is_letter([x - LETTER_POSITION * north_x, y - LETTER_POSITION * north_y]) {
        (SOUTH, 1.0)
    } else if x.hypot(y) < 1.0 {
        (BACKGROUND, BACKGROUND_OPACITY)
    } else {
        (BACKGROUND, 0.0)
    }
}

/// Whether a position relative to the center of the letter N is on one of its lines.
fn is_letter([x, y]: [f32; 2]) -> bool {
    let [width, height] = LETTER_SIZE;
    let is_inside = x.abs() < width + HALF_LINE_WIDTH && y.abs() < height + HALF_LINE_WIDTH;
    let is_vertical = x.abs() > width - HALF_LINE_WIDTH;
    let is_diagonal = (x * height + y * width).abs() < HALF_LINE_WIDTH * width.hypot(height);
    is_inside && (is_vertical || is_diagonal)
}

fn mix(a: f32, b: f32, share: f32) -> f32 {
    a + share * (b - a)
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::camera::Orbit;
    use crate::mesh::Mesh;
    use crate::terrain::Patch;

    const WIDTH: usize = 1000;
    const HEIGHT: usize = 600;
    const GRAY: u8 = 100;

    fn picture(heading: f32, height: usize) -> Vec<[u8; 3]> {
        let mesh = Mesh::new(&Patch::synthetic(5000, 20, 1, |_, _| 500.0, |_, _| [0; 3]));
        let view = Orbit::new(&mesh, 1.6).facing(heading);
        let mut pixels = vec![GRAY; WIDTH * height * 3];
        draw(&mut pixels, WIDTH, &view);
        pixels.as_chunks().0.to_vec()
    }

    /// The average position of all pixels with a color, relative to the center.
    fn center_of(pixels: &[[u8; 3]], color: Color) -> [f32; 2] {
        let indices: Vec<usize> = (0..pixels.len()).filter(|i| pixels[*i] == color).collect();
        assert!(indices.len() > 100);
        let average = |position: fn(usize) -> usize| {
            let sum: usize = indices.iter().map(|index| position(*index)).sum();
            sum as f32 / indices.len() as f32 + 0.5
        };
        [
            average(|i| i % WIDTH) - 935.0,
            65.0 - average(|i| i / WIDTH),
        ]
    }

    #[test]
    fn needle_points_to_the_north() {
        for (heading, direction) in [
            (0.0, [0.0, 1.0]),
            (90.0, [-1.0, 0.0]),
            (180.0, [0.0, -1.0]),
            (270.0, [1.0, 0.0]),
        ] {
            let pixels = picture(heading, HEIGHT);
            let [x, y] = center_of(&pixels, NORTH);
            // the center of a triangle is at a third of its height, and the radius is 45 pixels
            let distance = 45.0 * (BASE + (NORTH_TIP - BASE) / 3.0);
            assert!((x - distance * direction[0]).abs() < 1.0, "{heading}: {x}");
            assert!((y - distance * direction[1]).abs() < 1.0, "{heading}: {y}");
            let [x, y] = center_of(&pixels, SOUTH);
            assert!(x * direction[0] + y * direction[1] < 5.0);
        }
    }

    #[test]
    fn everything_else_stays_the_same() {
        let pixels = picture(30.0, HEIGHT);
        for (index, pixel) in pixels.iter().enumerate() {
            let (x, y) = ((index % WIDTH) as f32, (index / WIDTH) as f32);
            let distance = (x - 934.5).hypot(y - 64.5);
            let is_changed = *pixel != [GRAY; 3];
            assert!(is_changed || distance > 44.0, "{x} {y}");
            assert!(!is_changed || distance < 46.0, "{x} {y}");
        }
    }

    #[test]
    fn letter_is_not_mirrored() {
        // the diagonal of an N goes from the upper left to the lower right
        let [width, height] = LETTER_SIZE;
        assert!(is_letter([-width / 2.0, height / 2.0]));
        assert!(!is_letter([width / 2.0, height / 2.0]));
        assert!(is_letter([width, height / 2.0]) && is_letter([-width, -height / 2.0]));
    }

    #[test]
    fn tiny_pictures_are_possible() {
        picture(0.0, 30);
        picture(0.0, 1);
        let mut nothing = [];
        let mesh = Mesh::new(&Patch::synthetic(5000, 20, 1, |_, _| 500.0, |_, _| [0; 3]));
        draw(&mut nothing, 1, &Orbit::new(&mesh, 1.0).facing(0.0));
    }
}
