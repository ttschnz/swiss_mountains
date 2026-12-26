//! Draws the terrain, without any graphics hardware, driver or display.
//!
//! This needs very little: project all points, fill the triangles between them while
//! keeping only the closest ones, and finally look up the colors. Several pictures can be
//! drawn in parallel.

use std::ops::Range;

use crate::blur::{self, Layer, Side};
use crate::camera::View;
use crate::compass;
use crate::mesh::Mesh;
use crate::sky::{self, Sky};
use crate::surroundings::{self, Surroundings};
use crate::terrain::Patch;

/// Samples per pixel, horizontally and vertically. The ground is seen at a flat angle,
/// so there is much more detail to average in the vertical direction.
const SAMPLES: [usize; 2] = [2, 3];

/// The sky changes slowly. So its color is only calculated for one of this many pixels in a
/// row, which is four times faster than for all of them.
const SKY_STEP: usize = 4;

/// Tolerance for samples exactly between two triangles.
const EPSILON: f32 = 1e-3;

/// Everything that is visible.
pub struct Scene<'a> {
    pub patch: &'a Patch,
    pub mesh: &'a Mesh,
    pub surroundings: &'a Surroundings,
    pub sky: &'a Sky,
}

/// Position on an image from 0 to 1. Stored as a fraction of 2^16 on the canvas to save
/// memory, as the access to it is what takes most of the time.
type ImagePosition = [f32; 2];

/// A corner of a triangle in the picture.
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
    /// In samples.
    width: usize,
    height: usize,
    /// The number of samples per pixel.
    samples: [usize; 2],
    /// 0 is infinitely far away. Negative values belong to the surroundings.
    nearness: Vec<f32>,
    position: Vec<[u16; 2]>,
}

/// A triangle and the positions of its corners on the image.
type Corners = [([f32; 3], ImagePosition); 3];

/// Returns the RGB values of a picture.
pub fn render(scene: &Scene, view: &View, width: usize, height: usize) -> Vec<u8> {
    let Scene {
        mesh, surroundings, ..
    } = scene;
    // becomes NaN where there is no data, but there are no triangles either
    let points: Vec<[f32; 3]> = mesh.points.iter().map(|p| view.project(*p)).collect();
    let project = |corners: &[u32; 3]| {
        corners.map(|index| {
            let [x, y, _] = mesh.points[index as usize];
            let position = [x, -y].map(|value| 0.5 + value / (2.0 * mesh.radius));
            (points[index as usize], position)
        })
    };
    // The outer part of the terrain turns into the surroundings. The wall has the colors of the
    // terrain above it, as it only fills small gaps between them.
    let reaches_edge = |corners: &&[u32; 3]| {
        corners.iter().any(|index| {
            let [x, y, _] = mesh.points[*index as usize];
            x * x + y * y > surroundings.fade * surroundings.fade
        })
    };
    let blur_at = |index: u32| {
        let [x, y, _] = mesh.points[index as usize];
        Side::Front.blur_at(view, [x, y], mesh.border)
    };

    let mut canvas = Canvas::new(width, height, SAMPLES);
    let mut edge = vec![];
    for corners in mesh.terrain.iter().chain(&mesh.wall) {
        let projected = project(corners);
        if reaches_edge(&corners) {
            if corners.iter().any(|index| blur_at(*index) > 0.0) {
                edge.push(projected);
            }
            // the layer in front of it already hides this part completely
            if blur_at(corners[0]) > blur::CUT {
                continue;
            }
        }
        canvas.triangle(projected, false);
    }

    // nothing is visible that is closer than this, and what is behind the camera has no position
    let closest = 0.2 * mesh.radius;
    let rings: Vec<Corners> = surroundings
        .triangles(view)
        .map(|corners| corners.map(|(point, position)| (view.project(point), position)))
        .filter(|corners| corners.iter().all(|([_, _, depth], _)| *depth > closest))
        .collect();
    let layer_height = (blur::WIDTH * height) as f32 / width as f32;
    let [back, front] = [Side::Back, Side::Front].map(|side| {
        let mut canvas = Canvas::new(blur::WIDTH, layer_height.round() as usize, [1, 1]);
        if side == Side::Front {
            for corners in &edge {
                canvas.triangle(*corners, false);
            }
        }
        for corners in &rings {
            canvas.triangle(*corners, true);
        }
        canvas.layer(scene, view, side).blur(side)
    });

    let mut pixels = canvas.resolve(scene, view, &back, &front);
    compass::draw(&mut pixels, width, view);
    pixels
}

/// The color of the terrain, which can already be blurred. All colors have 16 fractional bits.
fn terrain_color(scene: &Scene, position: [u16; 2], nearness: f32, sky: [f32; 3]) -> [u32; 3] {
    let Scene {
        patch,
        surroundings,
        ..
    } = scene;
    let color = image_color(&patch.texture, [patch.texture_size; 2], position);
    let [x, y] = terrain_point(scene, position);
    let Some((share, position)) = surroundings.fade_at(x, y) else {
        return color;
    };
    let position = position.map(|value| (value * 65536.0) as u16);
    let blurred = blurred_color(scene, position, nearness, sky);
    [0, 1, 2].map(|i| (color[i] as f32 + share * (blurred[i] - color[i] as f32)) as u32)
}

/// The color of the surroundings at a position on their image.
fn blurred_color(scene: &Scene, position: [u16; 2], nearness: f32, sky: [f32; 3]) -> [f32; 3] {
    let image = &scene.surroundings.image;
    let color = image_color(image, surroundings::IMAGE_SIZE, position);
    let haze = sky::haze(1.0 / (nearness * scene.mesh.radius));
    [0, 1, 2].map(|i| color[i] as f32 + haze * (sky[i] - color[i] as f32))
}

/// Where the terrain has this position on its image.
fn terrain_point(scene: &Scene, position: [u16; 2]) -> [f32; 2] {
    let [x, y] = position.map(|value| (f32::from(value) / 32768.0 - 1.0) * scene.mesh.radius);
    [x, -y]
}

impl Canvas {
    fn new(width: usize, height: usize, samples: [usize; 2]) -> Self {
        let [width, height] = [width * samples[0], height * samples[1]];
        Self {
            width,
            height,
            samples,
            nearness: vec![0.0; width * height],
            position: vec![[0; 2]; width * height],
        }
    }

    /// Draws a triangle whose corners were projected by the view.
    fn triangle(&mut self, corners: Corners, is_surroundings: bool) {
        let size = [self.width as f32, self.height as f32];
        let corners = corners.map(|([x, y, distance], position)| {
            let vertex = Vertex {
                x: (1.0 + x) / 2.0 * size[0],
                y: (1.0 - y) / 2.0 * size[1],
                nearness: 1.0 / distance,
            };
            (vertex, position)
        });
        let [(a, a_position), (b, b_position), (c, c_position)] = corners;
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

        // Some triangles are large, or tall and narrow. Without skipping the samples next to
        // them, they would take longer than the whole terrain.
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
                    let index = row * self.width + column;
                    if nearness > self.nearness[index].abs() {
                        self.nearness[index] = if is_surroundings { -nearness } else { nearness };
                        // the perspective within a triangle is negligible
                        self.position[index] = [0, 1]
                            .map(|i| mix(a_position[i], b_position[i], c_position[i]))
                            .map(|value| (value * 65536.0) as u16);
                    }
                }
                weights = [weight_b + step[0], weight_c + step[1]];
            }
        }
    }

    /// Looks up the colors of a layer. The last value is how much it is blurred.
    fn layer(&self, scene: &Scene, view: &View, side: Side) -> Layer {
        let mut pixels = Vec::with_capacity(self.width * self.height);
        for row in 0..self.height {
            let sky = self.sky(scene.sky, view, row);
            for column in 0..self.width {
                let index = row * self.width + column;
                let (position, nearness) = (self.position[index], self.nearness[index]);
                if nearness == 0.0 {
                    pixels.push([0.0; 4]);
                    continue;
                }
                let is_terrain = nearness > 0.0;
                let point = match is_terrain {
                    true => terrain_point(scene, position),
                    false => {
                        let position = position.map(|value| f32::from(value) / 65536.0);
                        scene.surroundings.point_at(position)
                    }
                };
                let blur = side.blur_at(view, point, scene.mesh.border);
                if blur == 0.0 {
                    pixels.push([0.0; 4]);
                    continue;
                }
                let sky = self.sky_at(&sky, column);
                let [red, green, blue] = match is_terrain {
                    true => terrain_color(scene, position, nearness, sky).map(|value| value as f32),
                    false => blurred_color(scene, position, -nearness, sky),
                }
                .map(|value| value / 65536.0);
                pixels.push([red, green, blue, blur]);
            }
        }
        let height = self.height;
        Layer { height, pixels }
    }

    /// Looks up the colors and averages the samples of each pixel. The layers are behind the
    /// terrain and in front of it.
    fn resolve(&self, scene: &Scene, view: &View, back: &Layer, front: &Layer) -> Vec<u8> {
        const COUNT: usize = SAMPLES[0] * SAMPLES[1];
        let mut pixels = Vec::with_capacity(self.width * self.height / COUNT * 3);
        for row in (0..self.height).step_by(SAMPLES[1]) {
            let sky = self.sky(scene.sky, view, row);
            let y = (row as f32 + SAMPLES[1] as f32 / 2.0) / self.height as f32;
            for column in (0..self.width).step_by(SAMPLES[0]) {
                let x = (column as f32 + SAMPLES[0] as f32 / 2.0) / self.width as f32;
                let front = front.get(x, y);
                let mut color = [0.0; 3];
                // the layer is opaque in a large part of the picture
                if front[3] < 0.999 {
                    let sky = self.sky_at(&sky, column);
                    let mut sum = [0; 3];
                    let mut rest = COUNT;
                    for y in 0..SAMPLES[1] {
                        let start = (row + y) * self.width + column;
                        for index in start..start + SAMPLES[0] {
                            let nearness = self.nearness[index];
                            if nearness > 0.0 {
                                let color =
                                    terrain_color(scene, self.position[index], nearness, sky);
                                sum = [0, 1, 2].map(|channel| sum[channel] + color[channel]);
                                rest -= 1;
                            }
                        }
                    }
                    color = sum.map(|value| value as f32 / (COUNT << 16) as f32);
                    if rest > 0 {
                        let back = back.get(x, y);
                        let share = rest as f32 / COUNT as f32;
                        color = [0, 1, 2].map(|i| {
                            let sky = sky[i] / 65536.0;
                            color[i] + share * (back[i] + (1.0 - back[3]) * sky)
                        });
                    }
                }
                let color = [0, 1, 2].map(|i| front[i] + (1.0 - front[3]) * color[i]);
                pixels.extend(color.map(|value| (value + 0.5) as u8));
            }
        }
        pixels
    }

    /// The color of the sky at a sample, with 16 fractional bits.
    fn sky_at(&self, row: &[[f32; 3]], column: usize) -> [f32; 3] {
        let step = self.samples[0] * SKY_STEP;
        let [a, b] = [0, 1].map(|offset| row[column / step + offset]);
        let share = (column % step) as f32 / step as f32;
        [0, 1, 2].map(|i| (a[i] + share * (b[i] - a[i])) * 65536.0)
    }

    /// The colors of the sky in a row of pixels from 0 to 255, see [SKY_STEP].
    fn sky(&self, sky: &Sky, view: &View, row: usize) -> Vec<[f32; 3]> {
        let step = self.samples[0] * SKY_STEP;
        let y = 1.0 - (2 * row + self.samples[1]) as f32 / self.height as f32;
        (0..self.width + step)
            .step_by(step)
            .map(|column| {
                let x = (2 * column + self.samples[0]) as f32 / self.width as f32 - 1.0;
                sky.color(view.direction(x, y)).map(|value| value * 255.0)
            })
            .collect()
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

/// Interpolates between the four closest pixels of an image. The result has 16 fractional
/// bits.
fn image_color(image: &[u8], [width, height]: [usize; 2], [x, y]: [u16; 2]) -> [u32; 3] {
    let [(column, x), (row, y)] = [(x, width), (y, height)].map(|(value, size)| {
        // relative to the center of the pixels, with 16 fractional bits
        let value = (u32::from(value) * size as u32).saturating_sub(1 << 15);
        ((value >> 16) as usize, value >> 8 & 0xff)
    });
    let pixel = |row: usize, column: usize| {
        let start = (row * width + column) * 3;
        let pixel = &image[start..start + 3];
        [pixel[0], pixel[1], pixel[2]].map(u32::from)
    };
    let (right, below) = ((column + 1).min(width - 1), (row + 1).min(height - 1));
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
    use crate::sky::Sun;

    const WIDTH: usize = 120;
    const HEIGHT: usize = 80;
    const RED: [u8; 3] = [200, 0, 0];
    const GREEN: [u8; 3] = [0, 200, 0];

    fn picture(patch: &Patch, heading: f32) -> Vec<[u8; 3]> {
        picture_with_size(patch, heading, WIDTH, HEIGHT)
    }

    /// The surroundings are blue, and the sun is always behind the camera.
    fn picture_with_size(patch: &Patch, heading: f32, width: usize, height: usize) -> Vec<[u8; 3]> {
        let mesh = Mesh::new(patch);
        let mut surroundings = Surroundings::new(patch, &mesh);
        surroundings.image = [0, 0, 200].repeat(surroundings.image.len() / 3);
        let scene = Scene {
            patch,
            mesh: &mesh,
            surroundings: &surroundings,
            sky: &Sky::new(Sun {
                azimuth: heading as i32 + 180,
                elevation: 40,
            }),
        };
        let view = Orbit::new(&mesh, width as f32 / height as f32).facing(heading);
        let pixels = render(&scene, &view, width, height);
        assert_eq!(pixels.len(), width * height * 3);
        pixels.as_chunks().0.to_vec()
    }

    /// Whether this is the sky or the surroundings.
    fn is_outside([red, _, blue]: [u8; 3]) -> bool {
        blue > red.saturating_add(30)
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
    fn there_are_no_gaps() {
        let height = |x: f32, y: f32| {
            if x.hypot(y) < 2000.0 {
                f32::NAN
            } else {
                500.0
            }
        };
        let patch = Patch::synthetic(5000, 100, 1, height, |_, _| RED);
        let pixels = picture(&patch, 45.0);
        assert!(is_outside(pixels[0]) && is_outside(pixels[WIDTH * HEIGHT - 1]));
        let mesh = Mesh::new(&patch);
        let view = Orbit::new(&mesh, WIDTH as f32 / HEIGHT as f32).facing(45.0);
        let [_, y, _] = view.project([0.0, 0.0, 500.0]);
        let row = ((1.0 - y) / 2.0 * HEIGHT as f32) as usize;
        let row = &pixels[row * WIDTH..][..WIDTH];
        assert!(is_outside(row[WIDTH / 2]));
        assert_eq!(row[WIDTH / 4], RED);
        assert_eq!(row[WIDTH - WIDTH / 4], RED);
        // apart from the hole, there must not be any gaps
        for row in pixels.chunks(WIDTH) {
            let transitions = row.windows(2).filter(|w| (w[0] == RED) != (w[1] == RED));
            assert!(transitions.count() <= 4);
        }
    }

    #[test]
    fn there_are_no_gaps_next_to_the_surroundings() {
        // the border is only as high as the first ring where the ring has a point
        let waves = surroundings::SECTORS as f32;
        let height = |x: f32, y: f32| 500.0 + 150.0 * (waves * x.atan2(y)).cos();
        let patch = Patch::synthetic(5000, 400, 1, height, |_, _| RED);
        let mesh = Mesh::new(&patch);
        // large enough to see the gaps
        let (width, height) = (6 * WIDTH, 6 * HEIGHT);
        for heading in [0.0, 100.0, 200.0, 300.0f32] {
            let view = Orbit::new(&mesh, width as f32 / height as f32).facing(heading);
            let (sin, cos) = heading.to_radians().sin_cos();
            let [_, y, _] = view.project([mesh.border * sin, mesh.border * cos, 650.0]);
            let row = ((1.0 - y) / 2.0 * height as f32) as usize + 1;
            // Below the opposite border, there is only the red terrain and the blue surroundings.
            // The sky is almost white.
            let pixels = &picture_with_size(&patch, heading, width, height)[row * width..];
            let sky = pixels.iter().filter(|[_, green, _]| *green > 120).count();
            assert_eq!(sky, 0, "at {heading}");
        }
    }

    #[test]
    fn terrain_is_not_visible_from_below() {
        // a bowl, so the border is higher than everything inside of it
        let height = |x: f32, y: f32| 500.0 + 0.3 * x.hypot(y);
        let patch = Patch::synthetic(5000, 60, 1, height, |_, _| RED);
        let mesh = Mesh::new(&patch);
        let orbit = Orbit::new(&mesh, WIDTH as f32 / HEIGHT as f32);
        // where the closest part of the border is
        let border = mesh.border;
        let [_, y, _] = orbit
            .facing(0.0)
            .project([0.0, -border, height(0.0, border)]);
        let end = ((1.0 - y) / 2.0 * HEIGHT as f32) as usize;
        for heading in [0.0, 100.0, 200.0, 300.0] {
            let pixels = picture(&patch, heading);
            let column = pixels.iter().skip(WIDTH / 2).step_by(WIDTH);
            let is_terrain: Vec<bool> = column.map(|pixel| !is_outside(*pixel)).collect();
            // Above it is the opposite side of the bowl, and below only the surroundings.
            assert!(is_terrain[end - 8..end - 1].iter().all(|x| *x));
            assert!(!is_terrain[end + 2..].iter().any(|x| *x), "{is_terrain:?}");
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
    fn colors_are_interpolated() {
        // two pixels next to each other, and the same below them
        let image = [0, 0, 100, 255, 0, 100].repeat(2);
        let color = |x: f32| {
            let position = [(x * 65536.0) as u16, 1 << 15];
            image_color(&image, [2, 2], position).map(|value| (value >> 16) as u8)
        };
        assert_eq!(color(0.0), [0, 0, 100]);
        assert_eq!(color(0.25), [0, 0, 100]);
        assert_eq!(color(0.5), [127, 0, 100]);
        assert_eq!(color(0.75), [255, 0, 100]);
        assert_eq!(color(0.9999), [255, 0, 100]);
    }
}
