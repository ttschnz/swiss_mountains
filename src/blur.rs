//! Makes the outlines of the mountains around the terrain soft, more and more with the
//! distance. So one does not see where exactly their ridges are.
//!
//! The surroundings are drawn on two small pictures (layers), which are blurred:
//!
//! - One is behind the terrain, which is drawn on top of it. So its outline stays sharp.
//! - The other one is drawn over the terrain, so there is a soft transition between them. It
//!   also contains the closest part of the terrain, which would have a sharp outline otherwise.
//!
//! The viewer (`viewer/viewer.js`) does exactly the same.

use crate::camera::View;

/// Pixels per row of a layer. It does not depend on the size of the picture, so the blur always
/// looks the same.
pub const WIDTH: usize = 400;
/// The radius of the blur in pixels, where it starts and where it is strongest. Without any
/// blur, one would see the pixels.
const RADIUS: [f32; 2] = [1.3, 7.0];
/// How much the closest part of the terrain is blurred where its layer becomes opaque.
const OPAQUE: f32 = 0.15;
/// From here on, it is only on the layer. This is slightly more, as the blur mixes it with what
/// is not opaque yet.
pub const CUT: f32 = 0.18;

/// Where a layer is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Side {
    /// Behind the terrain, or next to it.
    Back,
    /// Between the camera and the terrain.
    Front,
}

impl Side {
    /// How much a point is blurred, from 0 to 1. Points with 0 are not part of the layer.
    pub fn blur_at(self, view: &View, [x, y]: [f32; 2], border: f32) -> f32 {
        let away = x.hypot(y) / border;
        match self {
            Side::Back => ((away - 1.36) / 2.0).clamp(0.02, 1.0),
            Side::Front => {
                // Seen from the camera, everything in front of the terrain has more than 0.5.
                let t = ((view.front([x, y]) - 0.2) / 0.3).clamp(0.0, 1.0);
                ((away - 0.85) / 0.88).clamp(0.0, 1.0) * t * t * (3.0 - 2.0 * t)
            }
        }
    }
}

/// A small picture. Each pixel consists of a color from 0 to 255 and another value.
pub struct Layer {
    pub height: usize,
    pub pixels: Vec<[f32; 4]>,
}

impl Layer {
    /// Before, the last value of the pixels is how much they are blurred, or 0 if there is
    /// nothing. Afterwards it is their opacity, which their color is multiplied with.
    pub fn blur(&self, side: Side) -> Self {
        let samples = samples();
        let radius = |[.., blur]: [f32; 4]| match blur > 0.0 {
            true => RADIUS[0] + blur * (RADIUS[1] - RADIUS[0]),
            false => RADIUS[1],
        };
        let mut pixels = Vec::with_capacity(self.pixels.len());
        for row in 0..self.height as isize {
            for column in 0..WIDTH as isize {
                let own_radius = radius(self.pixels[row as usize * WIDTH + column as usize]);
                let mut sum = [0.0; 4];
                let mut total = 0.0;
                for [x, y, count] in samples.iter().copied() {
                    let row = (row + y).clamp(0, self.height as isize - 1) as usize;
                    let column = (column + x).clamp(0, WIDTH as isize - 1) as usize;
                    let pixel = self.pixels[row * WIDTH + column];
                    let [red, green, blue, blur] = pixel;
                    let mut radius = radius(pixel);
                    // what is further away does not cover what is in front of it
                    if side == Side::Back || blur == 0.0 {
                        radius = radius.min(own_radius);
                    }
                    let square = radius * radius;
                    let distance = (x * x + y * y) as f32;
                    if distance >= square {
                        continue;
                    }
                    let weight = count as f32 * (1.0 - distance / square) / square;
                    let opacity = match side {
                        Side::Back if blur > 0.0 => 1.0,
                        Side::Back => 0.0,
                        Side::Front => (blur / OPAQUE).min(1.0),
                    };
                    let share = weight * opacity;
                    for (sum, value) in sum.iter_mut().zip([red, green, blue, 1.0]) {
                        *sum += share * value;
                    }
                    total += weight;
                }
                pixels.push(sum.map(|value| value / total));
            }
        }
        let height = self.height;
        Self { height, pixels }
    }

    /// Interpolates between the four closest pixels. The position is from 0 to 1.
    pub fn get(&self, x: f32, y: f32) -> [f32; 4] {
        let find = |position: f32, size: usize| {
            let position = (position * size as f32 - 0.5).clamp(0.0, (size - 1) as f32);
            let start = position as usize;
            (start, (start + 1).min(size - 1), position - start as f32)
        };
        let (left, right, x) = find(x, WIDTH);
        let (above, below, y) = find(y, self.height);
        let [a, b] = [left, right].map(|column| self.pixels[above * WIDTH + column]);
        let [c, d] = [left, right].map(|column| self.pixels[below * WIDTH + column]);
        [0, 1, 2, 3].map(|i| {
            let above = a[i] + x * (b[i] - a[i]);
            let below = c[i] + x * (d[i] - c[i]);
            above + y * (below - above)
        })
    }
}

/// The pixels that are averaged, relative to the one in the center, and how much they count.
/// Further away, not all of them are needed, so the others count more.
fn samples() -> Vec<[isize; 3]> {
    let reach = RADIUS[1].ceil() as isize;
    let offsets = (-reach..=reach).flat_map(|y| (-reach..=reach).map(move |x| (x, y)));
    offsets
        .filter_map(|(x, y)| match x * x + y * y {
            square if square as f32 >= RADIUS[1] * RADIUS[1] => None,
            ..=5 => Some([x, y, 1]),
            6..=16 => ((x + y) % 2 == 0).then_some([x, y, 2]),
            _ => (x % 2 == 0 && y % 2 == 0).then_some([x, y, 4]),
        })
        .collect()
}

#[cfg(test)]
mod test {
    use super::*;

    const HEIGHT: usize = 40;
    const RED: [f32; 3] = [200.0, 0.0, 0.0];
    const BLUE: [f32; 3] = [0.0, 0.0, 200.0];

    /// Everything on the left side is red, and everything on the right side is blue. Returns
    /// the pixels in a row from the middle to both sides.
    fn blur(side: Side, left: f32, right: f32) -> Vec<[f32; 4]> {
        let pixels = (0..WIDTH * HEIGHT).map(|index| {
            let is_left = index % WIDTH < WIDTH / 2;
            let ([r, g, b], blur) = if is_left { (RED, left) } else { (BLUE, right) };
            [r, g, b, blur]
        });
        let height = HEIGHT;
        let pixels = pixels.collect();
        let blurred = Layer { height, pixels }.blur(side);
        blurred.pixels[20 * WIDTH..21 * WIDTH].to_vec()
    }

    /// The number of pixels with a value between the ones on both sides.
    fn width(row: &[[f32; 4]], channel: usize) -> usize {
        let [start, end] = [row[100][channel], row[300][channel]];
        let [low, high] = [start.min(end) + 0.02, start.max(end) - 0.02];
        let is_between = |pixel: &&[f32; 4]| (low..high).contains(&pixel[channel]);
        row.iter().filter(is_between).count()
    }

    #[test]
    fn outlines_get_softer() {
        for side in [Side::Back, Side::Front] {
            // there is nothing on the right side
            let row = |blur| blur_with_nothing(side, blur);
            let widths = [0.2, 0.6, 1.0].map(|blur| width(&row(blur), 3));
            assert!(widths[0] < widths[1] && widths[1] < widths[2], "{widths:?}");
            assert!((8..=14).contains(&widths[2]), "{widths:?}");
            for blur in [0.2, 0.6, 1.0] {
                let row = row(blur);
                // it gets neither larger nor smaller
                let [inside, outside] = [199, 200].map(|column: usize| row[column][3]);
                assert!((inside + outside - 1.0).abs() < 0.1, "{inside} {outside}");
                assert!(row[100][3] > 0.999 && row[300][3] == 0.0);
                assert!(row.windows(2).all(|pair| pair[0][3] >= pair[1][3]));
                // the colors do not change
                for [red, _, blue, opacity] in row {
                    assert!((red - 200.0 * opacity).abs() < 0.01 && blue == 0.0);
                }
            }
        }
    }

    fn blur_with_nothing(side: Side, left: f32) -> Vec<[f32; 4]> {
        blur(side, left, 0.0)
    }

    #[test]
    fn close_outlines_stay_sharp_in_front_of_blurred_ones() {
        // further away means more blur behind the terrain
        let sharp = blur(Side::Back, 0.02, 1.0);
        assert!(width(&sharp, 0) <= 4, "{}", width(&sharp, 0));
        // in front of the terrain it is the other way round
        let soft = blur(Side::Front, 0.2, 1.0);
        assert!(width(&soft, 2) >= 7, "{}", width(&soft, 2));
        // there are no gaps between them
        for row in [sharp, soft] {
            assert!(row.iter().all(|pixel| (pixel[3] - 1.0).abs() < 1e-3));
        }
    }

    #[test]
    fn samples_represent_the_whole_area() {
        let samples = samples();
        let area: isize = samples.iter().map(|[_, _, count]| count).sum();
        let expected = std::f32::consts::PI * RADIUS[1] * RADIUS[1];
        assert!((area as f32 / expected - 1.0).abs() < 0.1, "{area}");
        for axis in 0..2 {
            assert_eq!(samples.iter().map(|s| s[axis] * s[2]).sum::<isize>(), 0);
        }
    }
}
