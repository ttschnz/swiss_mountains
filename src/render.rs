//! Draws the terrain, without any graphics hardware, driver or display.
//!
//! As the terrain is a regular grid, this needs very little: project all points of the
//! grid, fill the triangles between them while keeping only the closest ones, and
//! finally look up the colors. Several pictures can be drawn in parallel.

use crate::camera::View;
use crate::terrain::Patch;

/// Color of the background.
pub const BACKGROUND: [u8; 3] = [10, 10, 13];

/// Samples per pixel, horizontally and vertically. The ground is seen at a flat angle,
/// so there is much more detail to average in the vertical direction.
const SAMPLES: [usize; 2] = [2, 3];

/// Tolerance for samples exactly between two triangles.
const EPSILON: f32 = 1e-3;

/// Position on the texture, from 0 to 1. Stored as a fraction of 2^16 on the canvas to
/// save memory, as the access to it is what takes most of the time.
type TexturePosition = [f32; 2];

/// A point of the grid in the picture.
#[derive(Clone, Copy)]
struct Vertex {
    /// Position in samples from the top left corner.
    x: f32,
    y: f32,
    /// The inverse of the distance. Unlike the distance, it changes linearly along a
    /// triangle in the picture.
    nearness: f32,
}

/// The visible surface for each sample.
struct Canvas {
    width: usize,
    height: usize,
    /// 0 is infinitely far away.
    nearness: Vec<f32>,
    position: Vec<[u16; 2]>,
    /// Everything on the texture that is further away from the center than the square
    /// root of this is cut off, which gives a smooth border.
    radius_squared: f32,
}

/// Returns the RGB values of a picture of the terrain.
pub fn render(patch: &Patch, view: &View, width: usize, height: usize) -> Vec<u8> {
    let grid = patch.grid;
    let samples = width * SAMPLES[0] * height * SAMPLES[1];
    let mut canvas = Canvas {
        width: width * SAMPLES[0],
        height: height * SAMPLES[1],
        nearness: vec![0.0; samples],
        position: vec![[0; 2]; samples],
        radius_squared: patch.visible_radius().powi(2),
    };
    let vertices: Vec<Vertex> = patch
        .heights
        .iter()
        .enumerate()
        .map(|(index, height)| {
            // points without data become NaN here
            let (x, y) = patch.position(index / grid, index % grid);
            let [x, y, distance] = view.project([x, y, *height]);
            Vertex {
                x: (1.0 + x) / 2.0 * canvas.width as f32,
                y: (1.0 - y) / 2.0 * canvas.height as f32,
                nearness: 1.0 / distance,
            }
        })
        .collect();

    let corner = |row: usize, column: usize| {
        let position = [column, row].map(|index| (index as f32 + 0.5) / grid as f32);
        (vertices[row * grid + column], position)
    };
    for row in 0..grid - 1 {
        for column in 0..grid - 1 {
            let north_east = corner(row, column + 1);
            let south_west = corner(row + 1, column);
            canvas.triangle([corner(row, column), south_west, north_east]);
            canvas.triangle([north_east, south_west, corner(row + 1, column + 1)]);
        }
    }
    canvas.resolve(patch)
}

impl Canvas {
    fn triangle(&mut self, corners: [(Vertex, TexturePosition); 3]) {
        let [(a, a_position), (b, b_position), (c, c_position)] = corners;
        // Twice the area of the triangle. Is NaN if there is no data for a corner.
        let (ab, ac) = ((b.x - a.x, b.y - a.y), (c.x - a.x, c.y - a.y));
        let area = ab.0 * ac.1 - ab.1 * ac.0;
        if area == 0.0 || area.is_nan() {
            return;
        }

        // Samples whose center could be in the triangle. Most triangles are so small that
        // often there are none. The conversion to an integer rounds towards zero.
        let range = |[a, b, c]: [f32; 3], size: usize| {
            let start = (a.min(b).min(c) + 0.5) as usize;
            let end = (a.max(b).max(c) + 0.5) as usize;
            start..end.min(size)
        };
        let columns = range([a.x, b.x, c.x], self.width);
        let rows = range([a.y, b.y, c.y], self.height);

        // How much b and c contribute at the first sample, and the change per column.
        let step = (ac.1 / area, -ab.1 / area);
        for row in rows {
            let x = columns.start as f32 + 0.5 - a.x;
            let y = row as f32 + 0.5 - a.y;
            let mut weight_b = (x * ac.1 - y * ac.0) / area;
            let mut weight_c = (y * ab.0 - x * ab.1) / area;
            for column in columns.clone() {
                let is_inside = weight_b >= -EPSILON
                    && weight_c >= -EPSILON
                    && weight_b + weight_c <= 1.0 + EPSILON;
                if is_inside {
                    let mix = |a: f32, b: f32, c: f32| a + weight_b * (b - a) + weight_c * (c - a);
                    let nearness = mix(a.nearness, b.nearness, c.nearness);
                    // the perspective within a triangle is negligible
                    let position = [0, 1].map(|i| mix(a_position[i], b_position[i], c_position[i]));
                    self.draw(row * self.width + column, nearness, position);
                }
                weight_b += step.0;
                weight_c += step.1;
            }
        }
    }

    fn draw(&mut self, index: usize, nearness: f32, position: TexturePosition) {
        let [x, y] = position.map(|value| value - 0.5);
        if nearness > self.nearness[index] && x * x + y * y < self.radius_squared {
            self.nearness[index] = nearness;
            self.position[index] = position.map(|value| (value * 65536.0) as u16);
        }
    }

    /// Looks up the colors and averages the samples of each pixel.
    fn resolve(&self, patch: &Patch) -> Vec<u8> {
        const COUNT: u32 = (SAMPLES[0] * SAMPLES[1]) as u32;
        let mut pixels = Vec::with_capacity(self.width * self.height / COUNT as usize * 3);
        for row in (0..self.height).step_by(SAMPLES[1]) {
            for column in (0..self.width).step_by(SAMPLES[0]) {
                let mut sum = [COUNT << 15; 3]; // rounds to the nearest value
                let mut hits = 0;
                for y in 0..SAMPLES[1] {
                    let start = (row + y) * self.width + column;
                    for index in start..start + SAMPLES[0] {
                        if self.nearness[index] > 0.0 {
                            let color = texture_color(patch, self.position[index]);
                            sum = [0, 1, 2].map(|channel| sum[channel] + color[channel]);
                            hits += 1;
                        }
                    }
                }
                let background = BACKGROUND.map(|value| (u32::from(value) << 16) * (COUNT - hits));
                pixels.extend(
                    [0, 1, 2].map(|channel| {
                        ((sum[channel] + background[channel]) / (COUNT << 16)) as u8
                    }),
                );
            }
        }
        pixels
    }
}

/// Interpolates between the four closest pixels of the texture. The result has 16
/// fractional bits.
fn texture_color(patch: &Patch, position: [u16; 2]) -> [u32; 3] {
    let last = patch.texture_size - 1;
    let [(column, x), (row, y)] = position.map(|value| {
        // relative to the center of the pixels, with 16 fractional bits
        let value = (u32::from(value) * patch.texture_size as u32).saturating_sub(1 << 15);
        ((value >> 16) as usize, value >> 8 & 0xff)
    });
    let pixel = |row: usize, column: usize| {
        let start = (row * patch.texture_size + column) * 3;
        let pixel = &patch.texture[start..start + 3];
        [pixel[0], pixel[1], pixel[2]].map(u32::from)
    };
    let (right, below) = ((column + 1).min(last), (row + 1).min(last));
    let [a, b] = [pixel(row, column), pixel(row, right)];
    let [c, d] = [pixel(below, column), pixel(below, right)];
    [0, 1, 2].map(|channel| {
        (a[channel] * (256 - x) + b[channel] * x) * (256 - y)
            + (c[channel] * (256 - x) + d[channel] * x) * y
    })
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::camera::Orbit;

    const WIDTH: usize = 120;
    const HEIGHT: usize = 80;
    const RED: [u8; 3] = [200, 0, 0];
    const GREEN: [u8; 3] = [0, 200, 0];

    fn picture(patch: &Patch, heading: f32) -> Vec<[u8; 3]> {
        let orbit = Orbit::new(patch, WIDTH as f32 / HEIGHT as f32);
        let pixels = render(patch, &orbit.facing(heading), WIDTH, HEIGHT);
        assert_eq!(pixels.len(), WIDTH * HEIGHT * 3);
        pixels.as_chunks().0.to_vec()
    }

    /// The average column of all pixels with this color.
    fn center_of(pixels: &[[u8; 3]], color: [u8; 3]) -> f32 {
        let columns = || (0..pixels.len()).filter(|i| pixels[*i] == color);
        assert!(columns().count() > 100);
        columns().map(|i| (i % WIDTH) as f32).sum::<f32>() / columns().count() as f32
    }

    #[test]
    fn picture_is_not_mirrored() {
        // the east is red, the west is green
        let color = |x: f32, _| if x > 0.0 { RED } else { GREEN };
        let patch = Patch::synthetic(5000, 50, 50, |_, _| 500.0, color);
        let to_north = picture(&patch, 0.0);
        assert!(center_of(&to_north, RED) > center_of(&to_north, GREEN));
        let to_south = picture(&patch, 180.0);
        assert!(center_of(&to_south, RED) < center_of(&to_south, GREEN));
        // the picture is symmetric, so there should be nothing left or right of it
        assert!((center_of(&to_north, RED) + center_of(&to_north, GREEN) - 119.0).abs() < 1.0);
    }

    #[test]
    fn close_terrain_hides_what_is_behind() {
        // a tower in the center, and a green field directly north of it
        let height = |x: f32, y: f32| if x.hypot(y) < 1500.0 { 3000.0 } else { 500.0 };
        let color = |x: f32, y: f32| {
            if x.abs() < 500.0 && (2000.0..3000.0).contains(&y) {
                GREEN
            } else {
                RED
            }
        };
        let patch = Patch::synthetic(5000, 100, 100, height, color);
        let count = |heading| {
            let pixels = picture(&patch, heading);
            pixels.iter().filter(|pixel| **pixel == GREEN).count()
        };
        assert_eq!(count(0.0), 0);
        assert!(count(180.0) > 20);
    }

    #[test]
    fn holes_and_surroundings_show_the_background() {
        let height = |x: f32, y: f32| {
            if x.hypot(y) < 2000.0 {
                f32::NAN
            } else {
                500.0
            }
        };
        let patch = Patch::synthetic(5000, 100, 1, height, |_, _| RED);
        let pixels = picture(&patch, 45.0);
        assert_eq!(pixels[0], BACKGROUND);
        let view = Orbit::new(&patch, WIDTH as f32 / HEIGHT as f32).facing(45.0);
        let [_, y, _] = view.project([0.0, 0.0, 500.0]);
        let row = ((1.0 - y) / 2.0 * HEIGHT as f32) as usize;
        let row = &pixels[row * WIDTH..][..WIDTH];
        assert_eq!(row[WIDTH / 2], BACKGROUND);
        assert_eq!(row[WIDTH / 6], RED);
        assert_eq!(row[WIDTH - WIDTH / 6], RED);
        // apart from the hole, there must not be any gaps
        for row in pixels.chunks(WIDTH) {
            let transitions = row.windows(2).filter(|w| (w[0] == RED) != (w[1] == RED));
            assert!(transitions.count() <= 4);
        }
    }

    #[test]
    fn colors_are_interpolated() {
        let patch = Patch::synthetic(
            100,
            10,
            2,
            |_, _| 0.0,
            |x, _| {
                if x > 0.0 {
                    [255, 0, 100]
                } else {
                    [0, 0, 100]
                }
            },
        );
        let color = |x: f32| {
            let position = [(x * 65536.0) as u16, 1 << 15];
            texture_color(&patch, position).map(|value| (value >> 16) as u8)
        };
        assert_eq!(color(0.0), [0, 0, 100]);
        assert_eq!(color(0.25), [0, 0, 100]);
        assert_eq!(color(0.5), [127, 0, 100]);
        assert_eq!(color(0.75), [255, 0, 100]);
        assert_eq!(color(0.9999), [255, 0, 100]);
    }
}
