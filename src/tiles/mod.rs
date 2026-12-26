//! Access to the raster data of swisstopo.
//!
//! The height model swissALTI3D and the aerial images SWISSIMAGE are published as
//! one [cloud optimized GeoTIFF](https://cogeo.org) per square kilometre. Every
//! file contains the data at 2 m and at 4 m resolution, with the smaller version
//! stored at the beginning. As 4 m is enough for most purposes, usually only the
//! first part of a file is downloaded, which is about a fifth of it.

pub(crate) mod decode;
mod store;

use std::sync::LazyLock;

#[cfg(test)]
pub use store::synthetic;
pub use store::{TileRequest, TileStore};

/// A square kilometre, identified by the LV95 coordinates of its south-west corner
/// in kilometres.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tile {
    pub e: i32,
    pub n: i32,
}

impl Tile {
    /// Side length in metres.
    pub const SIZE: i32 = 1000;

    /// All tiles which are needed to cover the circle around a point (in metres).
    pub fn covering_circle(easting: i32, northing: i32, radius: i32) -> Vec<Tile> {
        // distance from the center to the closest point of the tile, per axis
        let distance = |center: i32, tile: i32| {
            let start = tile * Tile::SIZE;
            i64::from((start - center).max(center - start - Tile::SIZE).max(0))
        };
        let range = |center: i32| {
            (center - radius).div_euclid(Tile::SIZE)..=(center + radius).div_euclid(Tile::SIZE)
        };
        range(northing)
            .flat_map(|n| range(easting).map(move |e| Tile { e, n }))
            .filter(|tile| {
                distance(easting, tile.e).pow(2) + distance(northing, tile.n).pow(2)
                    < i64::from(radius).pow(2)
            })
            .collect()
    }
}

/// Which of the resolutions in a file to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Detail {
    /// 2 m per pixel, needs the whole file
    Full,
    /// 4 m per pixel, needs only the start of the file
    Overview,
}

impl Detail {
    /// The cheapest resolution that provides enough detail to be sampled at the
    /// given distance in metres.
    pub fn for_spacing(spacing: f64) -> Self {
        // Being slightly below the resolution of the overview is hardly visible,
        // but would require five times the data.
        if spacing >= 2.7 {
            Detail::Overview
        } else {
            Detail::Full
        }
    }

    /// Size of a pixel in metres.
    pub fn pixel_size(self) -> i32 {
        match self {
            Detail::Full => 2,
            Detail::Overview => 4,
        }
    }

    /// Pixels per side of a tile.
    pub fn tile_width(self) -> usize {
        (Tile::SIZE / self.pixel_size()) as usize
    }
}

/// The data sets of swisstopo which are used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Dataset {
    /// Height above sea level in metres.
    SwissAlti3d,
    /// Aerial images.
    SwissImage,
}

struct DatasetInfo {
    name: &'static str,
    collection: &'static str,
    file_suffix: &'static str,
    /// How much of a file has to be downloaded to get the overview. The largest one
    /// in a sample of 400 files needed 266 KB and 48 KB respectively. If this should
    /// ever be too short, the whole file is downloaded instead.
    overview_bytes: u64,
    years: LazyLock<YearMap>,
}

static SWISSALTI3D: DatasetInfo = DatasetInfo {
    name: "swissalti3d",
    collection: "ch.swisstopo.swissalti3d",
    file_suffix: "_2_2056_5728.tif",
    overview_bytes: 272 * 1024,
    years: LazyLock::new(|| YearMap::parse(include_str!("../../data/swissalti3d.txt"))),
};

static SWISSIMAGE: DatasetInfo = DatasetInfo {
    name: "swissimage-dop10",
    collection: "ch.swisstopo.swissimage-dop10",
    file_suffix: "_2_2056.tif",
    overview_bytes: 56 * 1024,
    years: LazyLock::new(|| YearMap::parse(include_str!("../../data/swissimage.txt"))),
};

impl Dataset {
    fn info(self) -> &'static DatasetInfo {
        match self {
            Dataset::SwissAlti3d => &SWISSALTI3D,
            Dataset::SwissImage => &SWISSIMAGE,
        }
    }

    /// Whether there is any data for this tile.
    pub fn covers(self, tile: Tile) -> bool {
        self.info().years.get(tile).is_some()
    }

    /// The name of the current version of a tile, or `None` if there is no data.
    fn item(self, tile: Tile) -> Option<String> {
        let info = self.info();
        let year = info.years.get(tile)?;
        Some(format!("{}_{year}_{}-{}", info.name, tile.e, tile.n))
    }

    /// Turns a downloaded file into what is stored locally. Fails if the file does not
    /// contain everything that is needed.
    fn prepare(self, file: Vec<u8>, detail: Detail) -> anyhow::Result<Vec<u8>> {
        match self {
            Dataset::SwissAlti3d => Ok(decode::pack_heights(&decode::heights(&file, detail)?)),
            Dataset::SwissImage => {
                decode::image(&file, detail)?;
                Ok(file)
            }
        }
    }
}

/// The year of the current version of each tile. Generated by
/// `examples/update_data.rs` in the form of a map: one character per tile, the
/// first line contains the coordinates of the top left one.
struct YearMap {
    west: i32,
    north: i32,
    rows: Vec<&'static [u8]>,
}

impl YearMap {
    fn parse(table: &'static str) -> Self {
        let mut lines = table.lines();
        let (west, north) = lines
            .next()
            .and_then(|header| header.split_once(' '))
            .expect("the first line contains the origin");
        YearMap {
            west: west.parse().expect("west is a number"),
            north: north.parse().expect("north is a number"),
            rows: lines.map(str::as_bytes).collect(),
        }
    }

    fn get(&self, tile: Tile) -> Option<u32> {
        let row = usize::try_from(self.north - tile.n).ok()?;
        let column = usize::try_from(tile.e - self.west).ok()?;
        let digit = *self.rows.get(row)?.get(column)?;
        Some(2010 + char::from(digit).to_digit(36)?)
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn index_contains_the_current_versions() {
        let tile = Tile { e: 2617, n: 1166 };
        assert_eq!(
            Dataset::SwissAlti3d.item(tile).as_deref(),
            Some("swissalti3d_2019_2617-1166")
        );
        assert_eq!(
            Dataset::SwissImage.item(tile).as_deref(),
            Some("swissimage-dop10_2021_2617-1166")
        );
    }

    #[test]
    fn index_has_no_data_abroad() {
        for (e, n) in [(2600, 1000), (2000, 1166), (2617, 9999), (9999, 1166)] {
            assert!(!Dataset::SwissAlti3d.covers(Tile { e, n }));
            assert!(!Dataset::SwissImage.covers(Tile { e, n }));
        }
    }

    #[test]
    fn index_is_complete() {
        let count = |dataset: Dataset| {
            dataset
                .info()
                .years
                .rows
                .iter()
                .flat_map(|row| row.iter())
                .filter(|digit| **digit != b'.')
                .count()
        };
        assert_eq!(count(Dataset::SwissAlti3d), 43645);
        assert_eq!(count(Dataset::SwissImage), 42689);
    }

    #[test]
    fn covering_circle_skips_corners() {
        // the circle touches all four neighbours, but not the diagonal ones
        let tiles = Tile::covering_circle(2_600_500, 1_200_500, 600);
        assert_eq!(tiles.len(), 5);
        assert!(tiles.contains(&Tile { e: 2600, n: 1200 }));
        assert!(tiles.contains(&Tile { e: 2599, n: 1200 }));
        assert!(!tiles.contains(&Tile { e: 2599, n: 1199 }));
        // a circle inside of a single tile
        let tiles = Tile::covering_circle(2_600_500, 1_200_500, 499);
        assert_eq!(tiles, [Tile { e: 2600, n: 1200 }]);
    }

    #[test]
    fn detail_depends_on_spacing() {
        assert_eq!(Detail::for_spacing(18.0), Detail::Overview);
        assert_eq!(Detail::for_spacing(1.0), Detail::Full);
        assert_eq!(Detail::Overview.tile_width(), 250);
        assert_eq!(Detail::Full.tile_width(), 500);
    }
}
