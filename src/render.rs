//! Draws the terrain, without any graphics hardware, driver or display.
//!
//! This needs very little: project all points, fill the triangles between them while
//! keeping only the closest ones, and finally look up the colors. Several pictures can be
//! drawn in parallel.

use std::ops::Range;

use crate::camera::View;
use crate::mesh::Mesh;
use crate::terrain::Patch;

/// Color of the background.
pub const BACKGROUND: [u8; 3] = [10, 10, 13];

/// Colors of the wall at its lower end, and at the altitude of the highest point.
pub const WALL: [[u8; 3]; 2] = [[26, 26, 30], [92, 90, 90]];

/// Samples per pixel, horizontally and vertically. The ground is seen at a flat angle,
/// so there is much more detail to average in the vertical direction.
const SAMPLES: [usize; 2] = [2, 3];

/// Tolerance for samples exactly between two triangles.
const EPSILON: f32 = 1e-3;

/// What there is at a certain point. For the terrain, this is the position on the texture
/// from 0 to 1. For the wall, it is [ON_WALL] and the relative height. Stored as a fraction
/// of 2^16 on the canvas to save memory, as the access to it is what takes most of the time.
type Surface = [f32; 2];

/// Never a position on the texture, because the terrain ends before.
const ON_WALL: f32 = 1.0;

/// A point of the mesh in the picture.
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
    surface: Vec<[u16; 2]>,
}

/// Returns the RGB values of a picture of the mesh, with the texture of the patch.
pub fn render(patch: &Patch, mesh: &Mesh, view: &View, width: usize, height: usize) -> Vec<u8> {
    let samples = width * SAMPLES[0] * height * SAMPLES[1];
    let mut canvas = Canvas {
        width: width * SAMPLES[0],
        height: height * SAMPLES[1],
        nearness: vec![0.0; samples],
        surface: vec![[0; 2]; samples],
    };
    let vertices: Vec<Vertex> = mesh
        .points
        .iter()
        .map(|point| {
            // becomes NaN where there is no data, but there are no triangles either
            let [x, y, distance] = view.project(*point);
            Vertex {
                x: (1.0 + x) / 2.0 * canvas.width as f32,
                y: (1.0 - y) / 2.0 * canvas.height as f32,
                nearness: 1.0 / distance,
            }
        })
        .collect();

    for corners in &mesh.terrain {
        canvas.triangle(corners.map(|index| {
            let [x, y, _] = mesh.points[index as usize];
            let position = [x, -y].map(|value| 0.5 + value / (2.0 * mesh.radius));
            (vertices[index as usize], position)
        }));
    }
    for corners in &mesh.wall {
        canvas.triangle(corners.map(|index| {
            let [_, _, z] = mesh.points[index as usize];
            let height = (z - mesh.bottom) / (mesh.top - mesh.bottom);
            (vertices[index as usize], [ON_WALL, height])
        }));
    }
    canvas.resolve(patch)
}

impl Canvas {
    fn triangle(&mut self, corners: [(Vertex, Surface); 3]) {
        let [(a, a_surface), (b, b_surface), (c, c_surface)] = corners;
        // Twice the area of the triangle. It is negative if the corners are in counterclockwise
        // order, as y points down. Otherwise, one would see it from behind.
        let (ab, ac) = ((b.x - a.x, b.y - a.y), (c.x - a.x, c.y - a.y));
        let area = ab.0 * ac.1 - ab.1 * ac.0;
        if area >= 0.0 {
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

        // Triangles of the wall are tall, narrow and slightly tilted. Without skipping the
        // samples next to them, they would take longer than the whole terrain.
        let is_tall = rows.len() > 16;
        // How much b and c contribute changes by this much per column.
        let scale = 1.0 / area;
        let step = [ac.1 * scale, -ab.1 * scale];
        let x = columns.start as f32 + 0.5 - a.x;
        for row in rows {
            let y = row as f32 + 0.5 - a.y;
            let mut weights = [(x * ac.1 - y * ac.0) * scale, (y * ab.0 - x * ab.1) * scale];
            let mut columns = columns.clone();
            if is_tall {
                let inside = columns_inside(weights, step, columns.len());
                weights = [0, 1].map(|i| weights[i] + inside.start as f32 * step[i]);
                columns = columns.start + inside.start..columns.start + inside.end;
            }
            for column in columns {
                let [weight_b, weight_c] = weights;
                let is_inside = weight_b >= -EPSILON
                    && weight_c >= -EPSILON
                    && weight_b + weight_c <= 1.0 + EPSILON;
                if is_inside {
                    let mix = |a: f32, b: f32, c: f32| a + weight_b * (b - a) + weight_c * (c - a);
                    let nearness = mix(a.nearness, b.nearness, c.nearness);
                    // the perspective within a triangle is negligible
                    let surface = [0, 1].map(|i| mix(a_surface[i], b_surface[i], c_surface[i]));
                    self.draw(row * self.width + column, nearness, surface);
                }
                weights = [weight_b + step[0], weight_c + step[1]];
            }
        }
    }

    fn draw(&mut self, index: usize, nearness: f32, surface: Surface) {
        if nearness > self.nearness[index] {
            self.nearness[index] = nearness;
            self.surface[index] = surface.map(|value| (value * 65536.0) as u16);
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
                            let color = match self.surface[index] {
                                [u16::MAX, height] => wall_color(height),
                                position => texture_color(patch, position),
                            };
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

/// The columns of a row in which a triangle is, or up to one more on both sides. `weights`
/// is how much the second and third corner contribute at the first column.
fn columns_inside(weights: [f32; 2], step: [f32; 2], count: usize) -> Range<usize> {
    let (mut first, mut last) = (0.0f32, count as f32);
    for (weight, step) in [
        (weights[0], step[0]),
        (weights[1], step[1]),
        (1.0 - weights[0] - weights[1], -step[0] - step[1]),
    ] {
        let end = -weight / step; // where this corner does not contribute anymore
        if step > 0.0 {
            first = first.max(end);
        } else if step < 0.0 {
            last = last.min(end);
        }
    }
    // the conversion to an integer rounds towards zero
    let end = (last + 2.0).max(0.0) as usize;
    let end = end.min(count);
    ((first - 1.0).ceil().max(0.0) as usize).min(end)..end
}

/// The color of the wall at a relative height. The result has 16 fractional bits.
fn wall_color(height: u16) -> [u32; 3] {
    let height = u32::from(height);
    [0, 1, 2].map(|channel| {
        let [bottom, top] = WALL.map(|color| u32::from(color[channel]));
        bottom * ((1 << 16) - height) + top * height
    })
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
    use std::cmp::Reverse;

    const WIDTH: usize = 120;
    const HEIGHT: usize = 80;
    const RED: [u8; 3] = [200, 0, 0];
    const GREEN: [u8; 3] = [0, 200, 0];

    fn picture(patch: &Patch, heading: f32) -> Vec<[u8; 3]> {
        let mesh = Mesh::new(patch);
        let orbit = Orbit::new(&mesh, WIDTH as f32 / HEIGHT as f32);
        let pixels = render(patch, &mesh, &orbit.facing(heading), WIDTH, HEIGHT);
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
        let mesh = Mesh::new(&patch);
        let view = Orbit::new(&mesh, WIDTH as f32 / HEIGHT as f32).facing(45.0);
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
    fn terrain_is_not_visible_from_below() {
        // a bowl, so the border is higher than everything inside of it
        let height = |x: f32, y: f32| 500.0 + 0.3 * x.hypot(y);
        let patch = Patch::synthetic(5000, 60, 1, height, |_, _| RED);
        let is_terrain = |[r, g, _]: [u8; 3]| r > g + 5;
        for heading in [0.0, 100.0, 200.0, 300.0] {
            let pixels = picture(&patch, heading);
            let column = pixels.iter().skip(WIDTH / 2).step_by(WIDTH).copied();
            let column: Vec<_> = column.filter(|pixel| *pixel != BACKGROUND).collect();
            // At the top is the opposite side of the bowl, seen from the inside.
            let end = column.iter().take_while(|p| is_terrain(**p)).count();
            assert!(end > 5, "{column:?}");
            // Below that is only the wall, which gets darker towards the bottom.
            let wall = &column[end..];
            assert!(wall.len() > 20, "{column:?}");
            assert!(!wall.iter().any(|pixel| is_terrain(*pixel)), "{column:?}");
            assert!(wall.is_sorted_by_key(|[r, _, _]| Reverse(*r)), "{column:?}");
        }
    }

    #[test]
    fn only_samples_outside_of_a_triangle_are_skipped() {
        let count = 200;
        for i in 0..5000 {
            // weights at the first column, and their change per column
            let noise = |seed: i32| ((i * 7 + seed) as f32 * 12.9898).sin() * 43758.547 % 1.0;
            let weights = [noise(1) * 5.0, noise(2) * 5.0];
            let step = [
                noise(3) * 0.2,
                if i % 10 == 0 { 0.0 } else { noise(4) * 0.2 },
            ];
            let range = columns_inside(weights, step, count);
            assert!(range.end <= count);
            for column in 0..count {
                let [b, c] = [0, 1].map(|i| weights[i] + column as f32 * step[i]);
                if b >= 0.0 && c >= 0.0 && b + c <= 1.0 {
                    assert!(
                        range.contains(&column),
                        "{column} {range:?} {weights:?} {step:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn wall_color_depends_on_the_height() {
        let color = |height: f32| wall_color((height * 65536.0) as u16).map(|v| (v >> 16) as u8);
        assert_eq!(color(0.0), WALL[0]);
        assert_eq!(color(0.5), [59, 58, 60]);
        assert_eq!(color(1.0), WALL[1].map(|value| value - 1)); // is never reached entirely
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
