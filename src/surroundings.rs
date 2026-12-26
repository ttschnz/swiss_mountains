//! What is around the terrain, up to the horizon: the same landscape, but coarse and blurred.
//!
//! It consists of rings that get wider towards the outside. So both the mesh and its image
//! lose more and more details with the distance.
//!
//! The heights and colors come from two images in `data/`. They contain Switzerland and the
//! countries around it, and are created by `examples/update_data.rs`. The detailed data ends
//! at the national border, so they also fill what is missing there.

use std::f32::consts::TAU;
use std::sync::LazyLock;

use crate::camera::View;
use crate::mesh::Mesh;
use crate::terrain::Patch;

/// LV95 coordinates of the north-west corner of both images in metres.
pub const WEST: i32 = 2_445_600;
pub const NORTH: i32 = 1_298_800;
/// Size of the pixels in metres.
pub const IMAGE_PIXEL_SIZE: i32 = 160;
pub const HEIGHT_PIXEL_SIZE: i32 = 200;
/// Difference in altitude between two shades of gray in metres.
pub const HEIGHT_STEP: f32 = 20.0;

static IMAGE: LazyLock<Raster> = LazyLock::new(|| {
    let file = include_bytes!("../data/surroundings.webp");
    Raster::decode(file, IMAGE_PIXEL_SIZE)
});
static HEIGHTS: LazyLock<Raster> = LazyLock::new(|| {
    let file = include_bytes!("../data/surroundings_heights.webp");
    Raster::decode(file, HEIGHT_PIXEL_SIZE)
});

/// The number of rings, and of points along each of them.
pub const RINGS: usize = 40;
pub const SECTORS: usize = 180;
/// Pixels of the image along a ring and across all of them.
pub const IMAGE_SIZE: [usize; 2] = [544, 256];
/// The part of the image on its left and right side that is there twice. Compressed images have
/// slightly wrong colors at their edges, which would be visible where a ring starts and ends.
pub const OVERLAP: f32 = 16.0 / 544.0;
/// How far the last ring is away from the center, as a multiple of the radius of the terrain.
pub const REACH: f32 = 8.0;
/// The part of the radius on which the heights change from the detailed to the coarse ones.
const TRANSITION: f32 = 0.25;
/// Where the terrain starts to turn into the surroundings, as a multiple of the radius of the
/// first ring. The image of the surroundings starts there too.
const FADE_START: f32 = 0.85;
/// The heights are averaged over an area with this width, as a multiple of the distance from
/// the center. So the mountains get softer towards the horizon.
const SOFTNESS: f32 = 0.12;
/// How far the wall below the first ring reaches below the lowest point, as a multiple of the
/// radius of this ring.
const WALL_HEIGHT: f32 = 0.02;

/// The color at LV95 coordinates.
pub fn color(easting: f64, northing: f64) -> [f32; 3] {
    IMAGE.get(easting, northing)
}

/// The altitude at LV95 coordinates.
pub fn height(easting: f64, northing: f64) -> f32 {
    let [_, gray, _] = HEIGHTS.get(easting, northing);
    gray * HEIGHT_STEP
}

/// An image that covers a known area.
struct Raster {
    width: usize,
    height: usize,
    pixel_size: f64,
    pixels: Vec<[u8; 3]>,
}

impl Raster {
    fn decode(file: &[u8], pixel_size: i32) -> Self {
        let image = webp::Decoder::new(file).decode();
        let image = image.expect("the image is part of the program");
        Self {
            width: image.width() as usize,
            height: image.height() as usize,
            pixel_size: pixel_size.into(),
            pixels: image.as_chunks().0.to_vec(),
        }
    }

    /// Interpolates between the four closest pixels. Outside of the image, the ones at its
    /// border are used.
    fn get(&self, easting: f64, northing: f64) -> [f32; 3] {
        let position = |distance: f64, size: usize| {
            let position = (distance / self.pixel_size - 0.5).clamp(0.0, (size - 1) as f64);
            let index = (position as usize).min(size - 2);
            (index, (position - index as f64) as f32)
        };
        let (column, x) = position(easting - f64::from(WEST), self.width);
        let (row, y) = position(f64::from(NORTH) - northing, self.height);
        let pixel = |row: usize, column: usize| self.pixels[row * self.width + column];
        let [a, b] = [pixel(row, column), pixel(row, column + 1)];
        let [c, d] = [pixel(row + 1, column), pixel(row + 1, column + 1)];
        [0, 1, 2].map(|i| {
            let above = mix(a[i].into(), b[i].into(), x);
            let below = mix(c[i].into(), d[i].into(), x);
            mix(above, below, y)
        })
    }
}

/// The surroundings of a patch.
#[derive(Debug, Clone, PartialEq)]
pub struct Surroundings {
    /// Radius of the first and the last ring in metres. From one ring to the next, it always
    /// grows by the same factor.
    pub radius: [f32; 2],
    /// Altitude of all points, as a multiple of `step` above `base`. They are ordered ring by
    /// ring from the inside to the outside, each clockwise and starting in the north.
    pub heights: Vec<u8>,
    pub base: f32,
    pub step: f32,
    /// The radius at which the terrain starts to turn into the surroundings, in metres.
    pub fade: f32,
    /// RGB values. A row of pixels corresponds to a ring, in the same order. The first one is at
    /// the radius `fade`, and the last one at the last ring.
    pub image: Vec<u8>,
}

impl Surroundings {
    pub fn new(patch: &Patch, mesh: &Mesh) -> Self {
        let radius = [mesh.border, REACH * mesh.radius];
        let center = [patch.area.easting, patch.area.northing].map(f64::from);

        // The first ring has to be at the same altitude as the terrain next to it.
        let border: Vec<f32> = (0..SECTORS)
            .map(|sector| {
                let [x, y] = position(radius, sector as f32 / SECTORS as f32, 0.0);
                patch.height_at(x, y)
            })
            .collect();
        let heights = (0..(RINGS + 1) * SECTORS).map(|index| {
            let (ring, sector) = (index / SECTORS, index % SECTORS);
            let part_of_rings = ring as f32 / RINGS as f32;
            let height = soft_height(center, sector, ring_radius(radius, part_of_rings));
            let distance = ring_radius(radius, part_of_rings) / mesh.radius;
            let t = ((distance - 1.0) / TRANSITION).clamp(0.0, 1.0);
            mix(border[sector], height, t * t * (3.0 - 2.0 * t))
        });
        let heights: Vec<f32> = heights.collect();
        let lowest = heights.iter().copied().fold(f32::INFINITY, f32::min);
        let highest = heights.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let step = (highest - lowest).max(1.0) / 255.0;

        let fade = FADE_START * mesh.border;
        // Every pixel is the average of 2 x 2 places, as it stands for a large area.
        let [width, height] = IMAGE_SIZE;
        let directions: Vec<(f32, f32)> = (0..2 * width)
            .map(|index| {
                let part_of_width = (index as f32 + 0.5) / (2 * width) as f32;
                let part_of_turn = (part_of_width - OVERLAP) / (1.0 - 2.0 * OVERLAP);
                (TAU * part_of_turn).sin_cos()
            })
            .collect();
        let mut image = Vec::with_capacity(3 * width * height);
        for row in 0..height {
            let distances = [0.25, 0.75]
                .map(|y| ring_radius([fade, radius[1]], (row as f32 + y) / height as f32));
            for directions in directions.as_chunks::<2>().0 {
                let mut sum = [0.0; 3];
                for distance in distances {
                    for (sin, cos) in directions {
                        let [x, y] = [sin, cos].map(|value| f64::from(distance * value));
                        let color = color(center[0] + x, center[1] + y);
                        sum = [0, 1, 2].map(|i| sum[i] + color[i]);
                    }
                }
                image.extend(sum.map(|value| (value / 4.0).round() as u8));
            }
        }
        Self {
            radius,
            heights: heights
                .iter()
                .map(|height| ((height - lowest) / step).round() as u8)
                .collect(),
            base: lowest,
            step,
            fade,
            image,
        }
    }

    /// The position on the image from 0 to 1.
    fn on_image(&self, part_of_turn: f32, distance: f32) -> [f32; 2] {
        let row = (distance / self.fade).ln() / (self.radius[1] / self.fade).ln();
        [mix(OVERLAP, 1.0 - OVERLAP, part_of_turn), row]
    }

    /// The point that belongs to a position on the image. Counterpart of [Self::on_image].
    pub fn point_at(&self, [column, row]: [f32; 2]) -> [f32; 2] {
        let distance = self.fade * (self.radius[1] / self.fade).powf(row);
        let (sin, cos) = (TAU * (column - OVERLAP) / (1.0 - 2.0 * OVERLAP)).sin_cos();
        [distance * sin, distance * cos]
    }

    /// How much the terrain has already turned into the surroundings, from 0 to 1, and which
    /// position on the image it has. Nothing if it is too far inside.
    pub fn fade_at(&self, x: f32, y: f32) -> Option<(f32, [f32; 2])> {
        let distance = x.hypot(y);
        if distance <= self.fade {
            return None;
        }
        let t = ((distance - self.fade) / (self.radius[0] - self.fade)).min(1.0);
        let part_of_turn = (x.atan2(y) / TAU).rem_euclid(1.0);
        Some((
            t * t * (3.0 - 2.0 * t),
            self.on_image(part_of_turn, distance),
        ))
    }

    /// The corners of all triangles in a view, in counterclockwise order when seen from above.
    /// Each one consists of its position in the scene, and on the image from 0 to 1.
    ///
    /// The first ones are a wall below the first ring that faces the terrain. The terrain has
    /// many more points along its border, so it is lower than the ring in some places. Without
    /// the wall, one would see the sky there.
    pub fn triangles(&self, view: &View) -> impl Iterator<Item = [([f32; 3], [f32; 2]); 3]> + '_ {
        let view = *view;
        let altitude = |ring: usize, sector: usize| {
            let height = self.heights[ring * SECTORS + sector % SECTORS];
            self.base + self.step * f32::from(height)
        };
        // the first line of points is the lower end of the wall, and then there is one per ring
        let corner = move |line: usize, sector: usize| {
            let ring = line.saturating_sub(1);
            let part_of_turn = sector as f32 / SECTORS as f32;
            let part_of_rings = ring as f32 / RINGS as f32;
            let [x, y] = position(self.radius, part_of_turn, part_of_rings);
            let z = match line {
                0 => self.base - WALL_HEIGHT * self.radius[0],
                _ => altitude(ring, sector),
            };
            let z = view.visible_altitude([x, y, z], altitude(0, sector), self.radius[0]);
            let on_image = self.on_image(part_of_turn, ring_radius(self.radius, part_of_rings));
            ([x, y, z], on_image)
        };
        (0..(RINGS + 1) * SECTORS).flat_map(move |index| {
            let (line, sector) = (index / SECTORS, index % SECTORS);
            let [a, b] = [corner(line, sector), corner(line, sector + 1)];
            let [c, d] = [corner(line + 1, sector), corner(line + 1, sector + 1)];
            [[a, b, c], [b, d, c]]
        })
    }
}

/// The average altitude around a point of a ring, see [SOFTNESS].
fn soft_height(center: [f64; 2], sector: usize, distance: f32) -> f32 {
    const COUNT: usize = 7;
    let offset = |index: usize| ((index as f32 + 0.5) / COUNT as f32 - 0.5) * SOFTNESS;
    let mut sum = 0.0;
    for index in 0..COUNT * COUNT {
        let (sin, cos) = (TAU * sector as f32 / SECTORS as f32 + offset(index % COUNT)).sin_cos();
        let distance = distance * (1.0 + offset(index / COUNT));
        let [x, y] = [sin, cos].map(|value| f64::from(distance * value));
        sum += height(center[0] + x, center[1] + y);
    }
    sum / (COUNT * COUNT) as f32
}

/// The position relative to the center. A turn starts in the north and is clockwise.
fn position(radius: [f32; 2], part_of_turn: f32, part_of_rings: f32) -> [f32; 2] {
    let (sin, cos) = (TAU * part_of_turn).sin_cos();
    let radius = ring_radius(radius, part_of_rings);
    [radius * sin, radius * cos]
}

fn ring_radius([first, last]: [f32; 2], part_of_rings: f32) -> f32 {
    first * (last / first).powf(part_of_rings)
}

fn mix(a: f32, b: f32, share: f32) -> f32 {
    a + share * (b - a)
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::camera::Orbit;

    /// The center is in Bern.
    fn patch(height: impl Fn(f32, f32) -> f32) -> Patch {
        Patch::synthetic(4000, 80, 1, height, |_, _| [0; 3])
    }

    #[test]
    fn images_are_in_the_right_place() {
        for (lake, easting, northing, altitude) in [
            ("Thunersee", 2_620_000.0, 1_173_500.0, 558.0),
            ("Lac Léman", 2_540_000.0, 1_145_000.0, 372.0),
            ("Bodensee", 2_750_000.0, 1_270_000.0, 396.0),
        ] {
            let [red, _, blue] = color(easting, northing);
            assert!(red + 15.0 < blue, "{lake} should be blue");
            assert!(
                (height(easting, northing) - altitude).abs() < 40.0,
                "{lake}"
            );
        }
        // the Matterhorn, and the valleys on both sides of it
        let summit = height(2_617_049.0, 1_091_673.0);
        assert!((4000.0..4478.0).contains(&summit), "{summit}");
        assert!(height(2_624_000.0, 1_096_800.0) < 1900.0);
        assert!(height(2_615_000.0, 1_086_800.0) < 2300.0);
    }

    #[test]
    fn nothing_is_missing_outside_of_the_images() {
        assert!(height(0.0, 0.0) >= 0.0);
        assert!(color(1e7, 1e7)
            .iter()
            .all(|value| (0.0..=255.0).contains(value)));
    }

    #[test]
    fn rings_continue_the_terrain() {
        let terrain = |x: f32, y: f32| 600.0 + 0.05 * x - 0.03 * y;
        let patch = patch(terrain);
        let mesh = Mesh::new(&patch);
        let surroundings = Surroundings::new(&patch, &mesh);
        assert_eq!(surroundings.radius, [mesh.border, 32_000.0]);
        assert_eq!(surroundings.heights.len(), (RINGS + 1) * SECTORS);
        assert_eq!(surroundings.image.len(), 544 * 256 * 3);

        let mut area = 0.0;
        let view = Orbit::new(&mesh, 1.6).facing(30.0);
        // the wall comes first
        for triangle in surroundings.triangles(&view).skip(2 * SECTORS) {
            let [a, b, c] = triangle.map(|(point, _)| point);
            let double = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            assert!(double > 0.0, "should be visible from above");
            area += double / 2.0;
            for [x, y, z] in [a, b, c] {
                if x.hypot(y) < mesh.border + 1.0 {
                    let expected = terrain(x, y);
                    assert!((z - expected).abs() < 20.0, "{z} != {expected}");
                }
            }
        }
        let [first, last] = surroundings.radius;
        let expected = 0.5 * TAU * (last * last - first * first);
        assert!((area / expected - 1.0).abs() < 0.01, "{area} != {expected}");
    }

    #[test]
    fn rings_are_where_the_images_say() {
        // the Bernese Alps are in the south-east, and the Jura is in the north-west
        let patch = patch(|_, _| 550.0);
        let surroundings = Surroundings::new(&patch, &Mesh::new(&patch));
        let point = |part_of_turn: f32| {
            let sector = (part_of_turn * SECTORS as f32) as usize;
            let height = surroundings.heights[RINGS * SECTORS + sector];
            surroundings.base + surroundings.step * f32::from(height)
        };
        for part_of_turn in [0.0, 0.1, 0.35, 0.5, 0.8] {
            let [x, y] = position(surroundings.radius, part_of_turn, 1.0);
            // the average of 3.8 x 3.8 km
            let offsets = || (-9..=9).map(|step| f64::from(step) * 200.0);
            let heights = offsets().flat_map(|east| {
                offsets().map(move |north| {
                    height(
                        2_600_000.0 + f64::from(x) + east,
                        1_200_000.0 + f64::from(y) + north,
                    )
                })
            });
            let expected = heights.sum::<f32>() / 361.0;
            let actual = point(part_of_turn);
            assert!((actual - expected).abs() < 50.0, "{actual} != {expected}");
        }
    }

    #[test]
    fn positions_on_the_image_belong_to_points() {
        let patch = patch(|_, _| 550.0);
        let surroundings = Surroundings::new(&patch, &Mesh::new(&patch));
        for [x, y] in [[3900.0, 100.0], [-9000.0, 2000.0], [-500.0, -20_000.0]] {
            let (_, position) = surroundings.fade_at(x, y).unwrap();
            let [actual_x, actual_y] = surroundings.point_at(position);
            assert!((actual_x - x).hypot(actual_y - y) < 1.0, "{x} {y}");
        }
    }

    #[test]
    fn image_overlaps() {
        let patch = patch(|_, _| 550.0);
        let surroundings = Surroundings::new(&patch, &Mesh::new(&patch));
        for row in surroundings.image.chunks(544 * 3) {
            let (start, end) = (&row[..32 * 3], &row[512 * 3..]);
            let difference = |(a, b): (&u8, &u8)| a.abs_diff(*b);
            assert!(start.iter().zip(end).map(difference).max() <= Some(1));
        }
    }

    #[test]
    fn surroundings_do_not_hide_the_terrain() {
        // the actual mountains around it are much higher
        let mut patch = Patch::synthetic(2000, 80, 1, |_, _| 1000.0, |_, _| [0; 3]);
        (patch.area.easting, patch.area.northing) = (2_645_000, 1_159_000);
        let mesh = Mesh::new(&patch);
        let surroundings = Surroundings::new(&patch, &mesh);
        for heading in [0.0, 90.0, 180.0, 270.0f32] {
            let view = Orbit::new(&mesh, 1.6).facing(heading);
            let corners = || surroundings.triangles(&view).flatten();
            assert!(corners().any(|([_, _, z], _)| z > 3500.0));
            // everything in front of the terrain is below its closest point in the picture
            let (sin, cos) = heading.to_radians().sin_cos();
            let border = [-mesh.border * sin, -mesh.border * cos, 1000.0];
            let [_, limit, distance] = view.project(border);
            for (point, _) in corners() {
                let [x, y, depth] = view.project(point);
                let is_in_front = x.abs() < 0.3 && (0.1..0.95 * distance).contains(&depth);
                assert!(!is_in_front || y < limit + 0.01, "{y} > {limit}");
            }
        }
    }
}
