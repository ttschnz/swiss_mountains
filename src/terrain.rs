//! The terrain around a peak.

use anyhow::{ensure, Result};
use fast_image_resize::images::TypedImage;
use fast_image_resize::pixels::{U8x3, F32};
use fast_image_resize::{FilterType, PixelTrait, ResizeAlg, ResizeOptions, Resizer};
use rayon::prelude::*;

use crate::surroundings;
use crate::tiles::{Dataset, Detail, Tile, TileRequest, TileStore};

/// A circle on the map. All values are in metres, the center is in LV95 coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub easting: i32,
    pub northing: i32,
    pub radius: i32,
}

/// How finely the terrain is sampled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolution {
    /// Number of heights along the diameter.
    pub grid: usize,
    /// Number of image pixels along the diameter.
    pub texture: usize,
}

/// Heights and an aerial image for an area, sampled on regular, north aligned grids
/// which cover the square around the circle.
///
/// The coordinate system is the one of the map: x points east, y north, and z up,
/// all in metres. The origin is the center of the area at sea level. This means that
/// anything with known LV95 coordinates can be placed in the scene by subtracting
/// the center.
#[derive(Debug, Clone, PartialEq)]
pub struct Patch {
    pub area: Area,
    /// Number of heights per side.
    pub grid: usize,
    /// Altitudes row by row from north to south, each from west to east. NaN outside
    /// of the circle.
    pub heights: Vec<f32>,
    /// Number of image pixels per side.
    pub texture_size: usize,
    /// RGB values in the same order as the heights.
    pub texture: Vec<u8>,
}

impl Area {
    /// All tiles that are necessary to load this area.
    pub fn requests(self, resolution: Resolution) -> Vec<TileRequest> {
        [
            (Dataset::SwissAlti3d, resolution.grid),
            (Dataset::SwissImage, resolution.texture),
        ]
        .into_iter()
        .flat_map(|(dataset, samples)| {
            let detail = self.detail(samples);
            self.tiles(samples)
                .into_iter()
                .map(move |tile| TileRequest {
                    dataset,
                    tile,
                    detail,
                })
        })
        .collect()
    }

    /// Distance between two samples in metres.
    fn spacing(self, samples: usize) -> f64 {
        2.0 * f64::from(self.radius) / samples as f64
    }

    fn detail(self, samples: usize) -> Detail {
        Detail::for_spacing(self.spacing(samples))
    }

    fn tiles(self, samples: usize) -> Vec<Tile> {
        // samples at the border take the area around them into account
        let margin = self.spacing(samples).ceil() as i32;
        Tile::covering_circle(self.easting, self.northing, self.radius + margin)
    }

    /// Whether a sample is within the circle. Uses integers to get the same result in
    /// the viewer.
    pub fn is_inside(row: usize, column: usize, samples: usize) -> bool {
        let distance_squared = |index: usize| (2 * index as i64 + 1 - samples as i64).pow(2);
        distance_squared(row) + distance_squared(column) < (samples as i64).pow(2)
    }
}

impl Patch {
    /// Loads and resamples the terrain. Where there is no data, e.g. behind the national
    /// border, it is replaced by the coarse surroundings. Fails if there are no heights at all.
    pub fn load(store: &TileStore, area: Area, resolution: Resolution) -> Result<Self> {
        let Resolution { grid, texture } = resolution;
        ensure!(
            area.radius > 0 && grid > 1 && texture > 0,
            "nothing to load"
        );
        ensure!(
            area.tiles(grid)
                .into_iter()
                .any(|tile| Dataset::SwissAlti3d.covers(tile)),
            "there is no height data for {area:?}"
        );

        let heights = sample(
            area,
            grid,
            FilterType::Box,
            |tile, detail| store.heights(tile, detail),
            |[height]: [f32; 1]| height.is_finite().then(|| F32::new(height)),
            |e, n| F32::new(surroundings::height(e, n)),
        )?;
        let heights: Vec<f32> = heights
            .into_iter()
            .enumerate()
            .map(|(index, height)| {
                if Area::is_inside(index / grid, index % grid, grid) {
                    height.0
                } else {
                    f32::NAN
                }
            })
            .collect();

        let pixels = sample(
            area,
            texture,
            FilterType::Lanczos3,
            |tile, detail| store.image(tile, detail),
            |color: [u8; 3]| Some(U8x3::new(color)),
            |e, n| U8x3::new(surroundings::color(e, n).map(|value| value.round() as u8)),
        )?;
        let mut pixels: Vec<[u8; 3]> = pixels.into_iter().map(|pixel| pixel.0).collect();
        fill_corners(&mut pixels, texture);

        Ok(Self {
            area,
            grid,
            heights,
            texture_size: texture,
            texture: pixels.into_flattened(),
        })
    }

    /// Position of a sample in metres relative to the center, towards east and north.
    pub fn position(&self, row: usize, column: usize) -> (f32, f32) {
        let radius = self.area.radius as f32;
        let coordinate = |index: usize| (2 * index + 1) as f32 / self.grid as f32 * radius - radius;
        (coordinate(column), -coordinate(row))
    }

    /// The altitude at a position relative to the center, or at the closest one with data.
    pub fn height_at(&self, x: f32, y: f32) -> f32 {
        let radius = self.area.radius as f32;
        let last = self.grid as f32 - 1.0;
        // slightly further inside, as there is no data outside of the circle
        [1.0, 0.99, 0.98, 0.95, 0.9]
            .into_iter()
            .map(|scale| {
                let index = |value: f32| {
                    let index = (scale * value / radius + 1.0) / 2.0 * self.grid as f32 - 0.5;
                    index.round().clamp(0.0, last) as usize
                };
                self.heights[index(-y) * self.grid + index(x)]
            })
            .find(|height| height.is_finite())
            .unwrap_or(0.0)
    }
}

#[cfg(test)]
impl Patch {
    /// Made up terrain for tests. Heights and colors are a function of the distance to
    /// the center towards east and north.
    pub fn synthetic(
        radius: i32,
        grid: usize,
        texture_size: usize,
        height: impl Fn(f32, f32) -> f32,
        color: impl Fn(f32, f32) -> [u8; 3],
    ) -> Self {
        let area = Area {
            easting: 2_600_000,
            northing: 1_200_000,
            radius,
        };
        let points = |samples: usize| {
            let position = move |index| (2 * index + 1) as f32 / samples as f32 * radius as f32;
            (0..samples * samples).map(move |index| {
                (
                    position(index % samples) - radius as f32,
                    radius as f32 - position(index / samples),
                )
            })
        };
        let heights = points(grid).enumerate().map(|(index, (x, y))| {
            if Area::is_inside(index / grid, index % grid, grid) {
                height(x, y)
            } else {
                f32::NAN
            }
        });
        Self {
            area,
            grid,
            heights: heights.collect(),
            texture_size,
            texture: points(texture_size)
                .flat_map(|(x, y)| color(x, y))
                .collect(),
        }
    }
}

/// Loads all tiles of an area and samples them on a regular grid.
///
/// Where there is no tile, or `to_pixel` returns nothing, `replacement` gets called with the
/// LV95 coordinates.
fn sample<P, T, const N: usize>(
    area: Area,
    samples: usize,
    filter: FilterType,
    load: impl Fn(Tile, Detail) -> Result<Option<Vec<T>>> + Sync,
    to_pixel: impl Fn([T; N]) -> Option<P> + Sync,
    replacement: impl Fn(f64, f64) -> P + Sync,
) -> Result<Vec<P>>
where
    P: PixelTrait,
    T: Copy + Send,
{
    let detail = area.detail(samples);
    let tiles = area.tiles(samples);
    let bounds = |coordinate: fn(&Tile) -> i32| {
        let coordinates = || tiles.iter().map(coordinate);
        let (min, max) = (coordinates().min(), coordinates().max());
        (min.unwrap_or(0), max.unwrap_or(0))
    };
    let (west, east) = bounds(|tile| tile.e);
    let (south, north) = bounds(|tile| tile.n);

    // Combine the tiles to one image. This is done sequentially, as each row consists
    // of several tiles, but it is only a copy.
    let tile_width = detail.tile_width();
    let width = (east - west + 1) as usize * tile_width;
    let height = (north - south + 1) as usize * tile_width;
    let pixel_size = f64::from(detail.pixel_size());
    let mut mosaic = vec![P::default(); width * height];
    let loaded = tiles
        .par_iter()
        .map(|tile| Ok((*tile, load(*tile, detail)?)))
        .collect::<Result<Vec<_>>>()?;
    for (tile, data) in loaded {
        let left = (tile.e - west) as usize * tile_width;
        let top = (north - tile.n) as usize * tile_width;
        let values = data.as_deref().map(|data| data.as_chunks().0);
        for index in 0..tile_width * tile_width {
            let (row, column) = (index / tile_width, index % tile_width);
            let pixel = values.and_then(|values| to_pixel(values[index]));
            mosaic[(top + row) * width + left + column] = pixel.unwrap_or_else(|| {
                let corner = [tile.e, tile.n + 1].map(|value| f64::from(value * Tile::SIZE));
                let [x, y] = [column, row].map(|index| (index as f64 + 0.5) * pixel_size);
                replacement(corner[0] + x, corner[1] - y)
            });
        }
    }

    // Pixels per metre is constant, so the area is an axis aligned square in the image.
    let left = f64::from(area.easting - area.radius - west * Tile::SIZE) / pixel_size;
    let top = f64::from((north + 1) * Tile::SIZE - area.northing - area.radius) / pixel_size;
    let side = 2.0 * f64::from(area.radius) / pixel_size;
    let source = TypedImage::from_pixels(width as u32, height as u32, mosaic)?;
    let mut target = TypedImage::from_pixels(
        samples as u32,
        samples as u32,
        vec![P::default(); samples * samples],
    )?;
    let options = ResizeOptions::new()
        .crop(left, top, side, side)
        .resize_alg(ResizeAlg::Convolution(filter));
    Resizer::new().resize_typed(&source, &mut target, &options)?;
    Ok(target.pixels().to_vec())
}

/// Replaces the pixels outside of the circle, which are never visible, by the average
/// color, so they do not take up any space in compressed images.
fn fill_corners(pixels: &mut [[u8; 3]], size: usize) {
    let center = size as f32 / 2.0;
    // keep some more, because pixels get mixed with their neighbours when scaled down
    let radius = center + 4.0;
    let visible = |row: usize| {
        let distance = row as f32 + 0.5 - center;
        let half = (radius * radius - distance * distance).sqrt();
        (center - half) as usize..((center + half) as usize).min(size)
    };

    let mut sum = [0u64; 3];
    let mut count = 0;
    for (row, line) in pixels.chunks(size).enumerate() {
        for pixel in &line[visible(row)] {
            for (sum, value) in sum.iter_mut().zip(pixel) {
                *sum += u64::from(*value);
            }
            count += 1;
        }
    }
    let average = sum.map(|sum| (sum / count.max(1)) as u8);
    for (row, line) in pixels.chunks_mut(size).enumerate() {
        let visible = visible(row);
        line[..visible.start].fill(average);
        line[visible.end..].fill(average);
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::tiles::synthetic;

    const AREA: Area = Area {
        easting: 2_600_300,
        northing: 1_170_600,
        radius: 700,
    };
    const RESOLUTION: Resolution = Resolution {
        grid: 70,
        texture: 100,
    };

    /// Rises by 20 % towards east and by 5 % towards north.
    fn slope(e: f64, n: f64) -> f32 {
        (1000.0 + 0.2 * (e - 2_600_300.0) + 0.05 * (n - 1_170_600.0)) as f32
    }

    /// Red in the east, green in the north.
    fn quadrants(e: f64, n: f64) -> [u8; 3] {
        [
            if e > 2_600_300.0 { 200 } else { 0 },
            if n > 1_170_600.0 { 200 } else { 0 },
            50,
        ]
    }

    fn tiles() -> Vec<Tile> {
        AREA.tiles(RESOLUTION.grid)
    }

    #[test]
    fn east_is_right_and_north_is_up() {
        let directory = tempfile::tempdir().unwrap();
        let store = synthetic::store(directory.path(), tiles(), slope, quadrants);
        let patch = Patch::load(&store, AREA, RESOLUTION).unwrap();

        assert_eq!(patch.position(0, 0), (-690.0, 690.0));
        assert_eq!(patch.position(69, 35), (10.0, -690.0));
        for row in 0..patch.grid {
            for column in 0..patch.grid {
                let height = patch.heights[row * patch.grid + column];
                let (x, y) = patch.position(row, column);
                if x.hypot(y) < 700.0 {
                    let expected = 1000.0 + 0.2 * x + 0.05 * y;
                    assert!((height - expected).abs() < 0.1, "{height} != {expected}");
                } else {
                    assert!(height.is_nan());
                }
            }
        }

        let color = |row: usize, column: usize| {
            let index = (row * patch.texture_size + column) * 3;
            <[u8; 3]>::try_from(&patch.texture[index..index + 3]).unwrap()
        };
        assert_eq!(color(30, 30), [0, 200, 50], "north-west");
        assert_eq!(color(30, 70), [200, 200, 50], "north-east");
        assert_eq!(color(70, 30), [0, 0, 50], "south-west");
        assert_eq!(color(70, 70), [200, 0, 50], "south-east");
    }

    /// A tile at the border of the country: there is data for it and its neighbours to the
    /// east and west, but not for the ones to the south.
    fn border_tile() -> Tile {
        let is_covered = |e, n| {
            Dataset::SwissAlti3d.covers(Tile { e, n }) && Dataset::SwissImage.covers(Tile { e, n })
        };
        let row = |e: i32, n: i32| [e - 1, e, e + 1].map(|e| is_covered(e, n));
        (1070..1300)
            .flat_map(|n| (2480..2840).map(move |e| (e, n)))
            .find(|(e, n)| row(*e, *n) == [true; 3] && row(*e, n - 1) == [false; 3])
            .map(|(e, n)| Tile { e, n })
            .unwrap()
    }

    #[test]
    fn missing_data_is_replaced() {
        let Tile { e, n } = border_tile();
        let area = Area {
            easting: e * 1000 + 500,
            northing: n * 1000 + 300,
            radius: 700,
        };
        let covered = area.tiles(RESOLUTION.grid).into_iter();
        let covered = covered.filter(|tile| Dataset::SwissAlti3d.covers(*tile));
        let directory = tempfile::tempdir().unwrap();
        let store = synthetic::store(directory.path(), covered, |_, _| 5000.0, |_, _| [250; 3]);
        let patch = Patch::load(&store, area, RESOLUTION).unwrap();
        let (easting, northing) = (f64::from(area.easting), f64::from(area.northing));
        for row in 0..patch.grid {
            let height = patch.heights[row * patch.grid + patch.grid / 2];
            let (x, y) = patch.position(row, patch.grid / 2);
            let expected = match y < -300.0 {
                true => surroundings::height(easting + f64::from(x), northing + f64::from(y)),
                false => 5000.0,
            };
            assert!((height - expected).abs() < 5.0, "{height} at {y}");
        }
        let color = |row: usize| patch.texture[3 * (row * patch.texture_size + 50)];
        assert_eq!(color(60), 250);
        let expected = surroundings::color(easting, northing - 560.0)[0];
        assert!((f32::from(color(90)) - expected).abs() < 5.0);
    }

    #[test]
    fn height_at_the_border() {
        let patch = Patch::synthetic(1000, 50, 1, |x, y| 500.0 + 0.1 * x + 0.2 * y, |_, _| [0; 3]);
        for (x, y) in [(0.0, 0.0), (100.0, -500.0), (-999.0, 0.0), (707.0, 707.0)] {
            let expected = 500.0 + 0.1 * x + 0.2 * y;
            assert!((patch.height_at(x, y) - expected).abs() < 15.0);
        }
    }

    #[test]
    fn missing_tiles_are_an_error() {
        // otherwise there would be holes in the terrain
        let directory = tempfile::tempdir().unwrap();
        let some = tiles().into_iter().skip(1);
        let store = synthetic::store(directory.path(), some, slope, quadrants);
        let error = Patch::load(&store, AREA, RESOLUTION).unwrap_err();
        assert!(error.to_string().contains("was not downloaded"));
    }

    #[test]
    fn fails_abroad() {
        let abroad = Area {
            northing: 1_000_000,
            ..AREA
        };
        let error = Patch::load(&TileStore::offline(""), abroad, RESOLUTION).unwrap_err();
        assert!(error.to_string().contains("no height data"));
    }

    #[test]
    fn requests_the_cheapest_sufficient_resolution() {
        let requests = AREA.requests(Resolution {
            grid: 100,
            texture: 1400,
        });
        let detail = |dataset| {
            let mut details = requests
                .iter()
                .filter(|request| request.dataset == dataset)
                .map(|request| request.detail);
            let first = details.next().unwrap();
            assert!(details.all(|detail| detail == first));
            first
        };
        assert_eq!(detail(Dataset::SwissAlti3d), Detail::Overview); // every 14 m
        assert_eq!(detail(Dataset::SwissImage), Detail::Full); // every metre
    }

    #[test]
    fn corners_get_the_average_color() {
        let mut pixels = vec![[0, 0, 0]; 40 * 40];
        for pixel in &mut pixels[..20 * 40] {
            *pixel = [100, 200, 0];
        }
        fill_corners(&mut pixels, 40);
        assert_eq!(pixels[0], [50, 100, 0]);
        assert_eq!(pixels[40 * 40 - 1], [50, 100, 0]);
        assert_eq!(pixels[10 * 40 + 20], [100, 200, 0]);
    }
}
