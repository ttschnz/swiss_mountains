//! Sections of the national map, to show where a mountain is.
//!
//! The map 1:500'000 is published as one large [cloud optimized GeoTIFF](https://cogeo.org).
//! It consists of pieces with 512 x 512 pixels, and starts with a list of their positions in
//! the file. This allows to download only the necessary ones. Mountains that are close to
//! each other share most of them.
//!
//! There is also a service that returns any section of the map as an image. But only
//! [20 of them per minute](https://www.geo.admin.ch/en/general-terms-of-use-fsdi) are
//! allowed, while there are hundreds of peaks in a canton.

use std::io::Cursor;
use std::ops::Range;
use std::path::PathBuf;

use anyhow::{ensure, Context, Result};
use log::{debug, info, warn};
use tiff::decoder::Decoder;
use tiff::tags::Tag;
use tiff::ColorType;

use crate::download::{self, Downloader, Failure};
use crate::files::write_atomically;
use crate::peaks::Peak;
use crate::tiles::decode::unpack_lzw;

/// Side length of a section in metres.
const SIZE: i32 = 20_000;
/// Pixels per side of a section.
pub const WIDTH: usize = (SIZE / PIXEL_SIZE) as usize;

const FILE: &str = "ch.swisstopo.pixelkarte-farbe-pk500.noscale/swiss-map-raster500_500/\
                    swiss-map-raster500_500_krel_25_2056.tif";
/// How much of the file has to be downloaded to know where the pieces are. This needs 9 KB
/// at the moment.
const INDEX_BYTES: u64 = 16 * 1024;
/// Size of a pixel in metres.
const PIXEL_SIZE: i32 = 25;
/// LV95 coordinates of the north-west corner of the map in metres.
const WEST: i32 = 2_443_000;
const NORTH: i32 = 1_340_000;
/// Size of the whole map in pixels.
const MAP_WIDTH: usize = 18_080;
const MAP_HEIGHT: usize = 12_640;
/// Pixels per side of a piece.
const PIECE_WIDTH: usize = 512;
const PIECE_BYTES: usize = PIECE_WIDTH * PIECE_WIDTH * 3;
/// Number of pieces per row and column. The last ones are only partially used.
const COLUMNS: usize = MAP_WIDTH.div_ceil(PIECE_WIDTH);
const ROWS: usize = MAP_HEIGHT.div_ceil(PIECE_WIDTH);

/// Local copy of the map, which downloads missing pieces.
///
/// Every piece is a file with its RGB values. The original compression only saves a third,
/// but each piece is needed for many peaks, and unpacking them took half of the time.
pub struct MapStore {
    directory: PathBuf,
    /// `None` if only the local copy should be used.
    downloader: Option<Downloader>,
}

/// A part of the map that is stored separately. The first one is in the north-west corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Piece {
    row: usize,
    column: usize,
}

/// The pixels of the whole map that show the surroundings of a peak.
struct Section {
    rows: Range<usize>,
    columns: Range<usize>,
}

impl MapStore {
    /// A store that downloads up to `threads` pieces at the same time.
    pub fn new(directory: impl Into<PathBuf>, threads: usize) -> Self {
        Self {
            directory: directory.into(),
            downloader: Some(Downloader::new(threads)),
        }
    }

    /// A store that only contains what was downloaded before.
    pub fn offline(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            downloader: None,
        }
    }

    /// Downloads everything that is needed for these peaks and not available locally.
    ///
    /// As with tiles, failures are only a warning here, and an error when trying to use what
    /// is missing.
    pub fn fetch(&self, peaks: &[&Peak]) {
        let Some(downloader) = &self.downloader else {
            return;
        };
        let mut missing: Vec<Piece> = peaks
            .iter()
            .filter_map(|peak| Section::around(peak).ok())
            .flat_map(|section| section.pieces())
            .collect();
        missing.sort_unstable();
        missing.dedup();
        let requested = missing.len();
        missing.retain(|piece| !self.path(*piece).is_file());
        if missing.is_empty() {
            debug!("all {requested} pieces of the map are available locally");
            return;
        }

        info!(
            "downloading {} of {requested} pieces of the map",
            missing.len()
        );
        let index = downloader.retry(FILE, |url| {
            let start = downloader.request(url, Some(0..INDEX_BYTES))?;
            parse_index(&start).map_err(Failure::invalid)
        });
        match index {
            Ok(index) => downloader.run("downloading the map", &missing, |piece| {
                let position = &index[piece.row * COLUMNS + piece.column];
                self.download(downloader, *piece, position)
            }),
            Err(error) => warn!("{error:#}"),
        }
    }

    /// Returns the RGB values of the section around a peak, which is in its center. It has
    /// [WIDTH] pixels per side.
    pub fn section(&self, peak: &Peak) -> Result<Vec<u8>> {
        let section = Section::around(peak)?;
        let mut pixels = vec![[0; 3]; WIDTH * WIDTH];
        for piece in section.pieces() {
            let rows = overlap(&section.rows, piece.row);
            let columns = overlap(&section.columns, piece.column);
            download::load(&self.path(piece), |content| {
                ensure!(content.len() == PIECE_BYTES, "wrong size");
                let content = content.as_chunks().0;
                for row in rows {
                    let source = row % PIECE_WIDTH * PIECE_WIDTH + columns.start % PIECE_WIDTH;
                    let target =
                        (row - section.rows.start) * WIDTH + columns.start - section.columns.start;
                    pixels[target..target + columns.len()]
                        .copy_from_slice(&content[source..source + columns.len()]);
                }
                Ok(())
            })?;
        }
        Ok(pixels.into_flattened())
    }

    /// Where a piece is stored. The name contains the coordinates of its north-west corner,
    /// so there is no confusion if the map should ever be divided differently.
    fn path(&self, Piece { row, column }: Piece) -> PathBuf {
        let metres = |index: usize| (index * PIECE_WIDTH) as i32 * PIXEL_SIZE;
        let name = format!("{}-{}.rgb", WEST + metres(column), NORTH - metres(row));
        self.directory.join("swiss-map-raster500").join(name)
    }

    /// Downloads a piece and returns the number of bytes.
    fn download(
        &self,
        downloader: &Downloader,
        piece: Piece,
        position: &Range<u64>,
    ) -> Result<usize> {
        let (pixels, size) = downloader.retry(FILE, |url| {
            let content = downloader.request(url, Some(position.clone()))?;
            let pixels = unpack_lzw(&content, PIECE_BYTES).map_err(Failure::invalid)?;
            Ok((pixels, content.len()))
        })?;
        write_atomically(&self.path(piece), &pixels)?;
        Ok(size)
    }
}

impl Section {
    /// Fails if the section is not entirely on the map.
    fn around(peak: &Peak) -> Result<Self> {
        let range = |distance: i32, limit: usize| {
            // the border between two pixels that is closest to the peak
            let center = (distance + PIXEL_SIZE / 2).div_euclid(PIXEL_SIZE);
            let start = usize::try_from(center - WIDTH as i32 / 2).ok()?;
            (start + WIDTH <= limit).then_some(start..start + WIDTH)
        };
        range(NORTH - peak.northing, MAP_HEIGHT)
            .zip(range(peak.easting - WEST, MAP_WIDTH))
            .map(|(rows, columns)| Self { rows, columns })
            .with_context(|| format!("{} is not on the map", peak.name))
    }

    fn pieces(&self) -> Vec<Piece> {
        let indices =
            |pixels: &Range<usize>| pixels.start / PIECE_WIDTH..pixels.end.div_ceil(PIECE_WIDTH);
        indices(&self.rows)
            .flat_map(|row| indices(&self.columns).map(move |column| Piece { row, column }))
            .collect()
    }
}

/// The rows or columns of a section that are on the piece with the given index.
fn overlap(section: &Range<usize>, piece: usize) -> Range<usize> {
    section.start.max(piece * PIECE_WIDTH)..section.end.min((piece + 1) * PIECE_WIDTH)
}

/// Finds the positions of all pieces, row by row. Only needs the start of the file.
fn parse_index(file: &[u8]) -> Result<Vec<Range<u64>>> {
    let mut decoder = Decoder::new(Cursor::new(file))?;
    let corner = decoder.get_tag_f64_vec(Tag::ModelTiepointTag)?;
    let pixel_size = decoder.get_tag_f64_vec(Tag::ModelPixelScaleTag)?;
    let offsets = decoder.get_tag_u64_vec(Tag::TileOffsets)?;
    let sizes = decoder.get_tag_u64_vec(Tag::TileByteCounts)?;
    ensure!(
        decoder.dimensions()? == (MAP_WIDTH as u32, MAP_HEIGHT as u32)
            && decoder.chunk_dimensions() == (PIECE_WIDTH as u32, PIECE_WIDTH as u32)
            && decoder.colortype()? == ColorType::RGB(8)
            && corner == [0, 0, 0, WEST, NORTH, 0].map(f64::from)
            && pixel_size == [PIXEL_SIZE, PIXEL_SIZE, 0].map(f64::from)
            && offsets.len() == ROWS * COLUMNS
            && sizes.len() == ROWS * COLUMNS,
        "the map has a different layout than expected"
    );
    Ok(offsets
        .into_iter()
        .zip(sizes)
        .map(|(offset, size)| offset..offset + size)
        .collect())
}

/// A map with made up content for tests.
#[cfg(test)]
pub mod synthetic {
    use super::*;
    use std::path::Path;

    /// Creates a store with everything that is needed for the given peaks. Colors are given
    /// as a function of the LV95 coordinates in metres.
    pub fn store(
        directory: &Path,
        peaks: &[&Peak],
        color: impl Fn(f64, f64) -> [u8; 3],
    ) -> MapStore {
        let store = MapStore::offline(directory);
        for piece in peaks.iter().flat_map(|peak| pieces(peak)) {
            write_atomically(&store.path(piece), &pixels(piece, &color)).unwrap();
        }
        store
    }

    pub(super) fn pieces(peak: &Peak) -> Vec<Piece> {
        Section::around(peak).unwrap().pieces()
    }

    /// The RGB values of a piece.
    pub(super) fn pixels(
        Piece { row, column }: Piece,
        color: impl Fn(f64, f64) -> [u8; 3],
    ) -> Vec<u8> {
        let metres = |piece: usize, pixel: usize| {
            ((piece * PIECE_WIDTH + pixel) as f64 + 0.5) * f64::from(PIXEL_SIZE)
        };
        (0..PIECE_WIDTH * PIECE_WIDTH)
            .flat_map(|index| {
                color(
                    f64::from(WEST) + metres(column, index % PIECE_WIDTH),
                    f64::from(NORTH) - metres(row, index / PIECE_WIDTH),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::download::mock::{response, serve};
    use crate::peaks;
    use weezl::{encode::Encoder, BitOrder};

    /// The start of the real file, which contains the positions of all pieces.
    const INDEX: &[u8] = include_bytes!("../tests/data/swiss-map-raster500_index.tif");

    /// A peak that is close to the middle of a piece, and therefore only needs four of them.
    fn peak() -> &'static Peak {
        let mut peaks = peaks::all().iter();
        peaks.find(|peak| peak.name == "Allalinhorn").unwrap()
    }

    #[test]
    fn peak_is_in_the_center() {
        let peak = peak();
        // the distance to the peak in steps of 100 m, and in which quadrant it is
        let color = |x: f64, y: f64| {
            let [x_step, y_step] = [x, y].map(|metres| (metres / 100.0 + 128.0) as u8);
            [x_step, y_step, u8::from(x > 0.0) + 2 * u8::from(y > 0.0)]
        };
        let directory = tempfile::tempdir().unwrap();
        let store = synthetic::store(directory.path(), &[peak], |e, n| {
            color(e - f64::from(peak.easting), n - f64::from(peak.northing))
        });
        let section = store.section(peak).unwrap();
        let section = section.as_chunks::<3>().0;
        assert_eq!(section.len(), 800 * 800);
        for (index, actual) in section.iter().enumerate() {
            let metres = |pixel: usize| (pixel as f64 + 0.5 - 400.0) * 25.0;
            let (x, y) = (metres(index % 800), -metres(index / 800));
            let expected = color(x, y);
            assert_eq!(actual[2], expected[2], "at {x}/{y}");
            // the peak can be anywhere within the pixel in the center
            assert!(actual[0].abs_diff(expected[0]) <= 1, "at {x}/{y}");
            assert!(actual[1].abs_diff(expected[1]) <= 1, "at {x}/{y}");
        }
    }

    #[test]
    fn all_peaks_are_on_the_map() {
        for peak in peaks::all() {
            assert!((4..=9).contains(&synthetic::pieces(peak).len()), "{peak:?}");
        }
    }

    #[test]
    fn downloads_only_what_is_needed_and_only_once() {
        let color = [50, 100, 150];
        let mut responses = vec![response("206 Partial Content", INDEX)];
        for piece in synthetic::pieces(peak()) {
            let pixels = synthetic::pixels(piece, |_, _| color);
            let mut encoder = Encoder::with_tiff_size_switch(BitOrder::Msb, 8);
            let content = encoder.encode(&pixels).unwrap();
            responses.push(response("206 Partial Content", &content));
        }
        let (downloader, requests) = serve(responses);
        let directory = tempfile::tempdir().unwrap();
        let store = MapStore {
            directory: directory.path().to_owned(),
            downloader: Some(downloader),
        };
        for _ in 0..3 {
            store.fetch(&[peak(), peak()]);
        }
        let section = store.section(peak()).unwrap();
        assert_eq!(section, color.repeat(800 * 800));

        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 5);
        assert!(requests[0].starts_with(
            "GET /ch.swisstopo.pixelkarte-farbe-pk500.noscale/swiss-map-raster500_500/\
             swiss-map-raster500_500_krel_25_2056.tif "
        ));
        assert!(requests[0].to_lowercase().contains("range: bytes=0-16383"));
        // determined with a different program
        let first = "range: bytes=564579511-565084160";
        assert!(requests[1].to_lowercase().contains(first));
    }

    #[test]
    fn failures_are_not_fatal() {
        // servers are allowed to send everything instead of a part, which is too much here
        let whole_file = b"HTTP/1.1 200 OK\r\nContent-Length: 661626697\r\n\r\n";
        for response in [response("404 Not Found", b""), whole_file.to_vec()] {
            let (downloader, requests) = serve(vec![response]);
            let directory = tempfile::tempdir().unwrap();
            let store = MapStore {
                directory: directory.path().to_owned(),
                downloader: Some(downloader),
            };
            store.fetch(&[peak()]);
            assert_eq!(requests.lock().unwrap().len(), 1);
            let error = store.section(peak()).unwrap_err();
            assert!(error.to_string().contains("was not downloaded"));
        }
    }

    #[test]
    fn rejects_files_with_a_different_layout() {
        assert_eq!(parse_index(INDEX).unwrap().len(), 900);
        assert!(parse_index(&INDEX[..INDEX.len() - 1]).is_err());
        assert!(parse_index(b"<html>login to this wifi</html>").is_err());

        // otherwise the maps would show the wrong place
        let mut moved = INDEX.to_vec();
        let west = f64::from(WEST).to_le_bytes();
        let position = moved.windows(8).position(|bytes| bytes == west).unwrap();
        moved[position..position + 8].copy_from_slice(&2_480_000f64.to_le_bytes());
        let error = parse_index(&moved).unwrap_err();
        assert!(error.to_string().contains("different layout"));
    }
}
