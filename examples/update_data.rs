//! Regenerates the compact tables in `data/` from the raw swisstopo downloads in
//! `data/raw/`.
//!
//! ```sh
//! git lfs pull --include "data/raw/*" --exclude ""   # raw files are not fetched by default
//! cargo run --release --example update_data
//! ```
//!
//! The raw files are only needed to run this. The program itself embeds the
//! tables, so it does not have to parse a 69 MB csv, extract an 80 MB database or
//! load a spatial sqlite extension just to find out which peaks are in a region.
//!
//! Where the raw files come from:
//! - `swissNAMES3D_PKT.csv`:
//!   <https://www.swisstopo.admin.ch/en/landscape-model-swissnames3d>
//! - `swissBOUNDARIES3D_1_5_LV95_LN02.gpkg`:
//!   <https://www.swisstopo.admin.ch/en/landscape-model-swissboundaries3d>
//! - `ch.swisstopo.swissalti3d.csv`:
//!   <https://ogd.swisstopo.admin.ch/services/swiseld/services/assets/ch.swisstopo.swissalti3d/search?format=application%2Fx.ascii-xyz%2Bzip&resolution=2.0&srid=2056&state=current&csv=true>
//! - `ch.swisstopo.swissimage.csv`:
//!   <https://ogd.swisstopo.admin.ch/services/swiseld/services/assets/ch.swisstopo.swissimage-dop10/search?format=image%2Ftiff%3B%20application%3Dgeotiff%3B%20profile%3Dcloud-optimized&resolution=2.0&srid=2056&state=current&csv=true>
//!
//! There is no file that tells when the aerial images were taken, only the year. So this is
//! requested from the [api](https://docs.geo.admin.ch) of swisstopo. The coarse image and the
//! heights of the surroundings are downloaded as well, which are about 50 MB.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::TAU;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;
use std::thread;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use fast_image_resize::images::TypedImage;
use fast_image_resize::pixels::{U8x3, F32};
use fast_image_resize::{ResizeOptions, Resizer};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use swiss_mountains::surroundings::{
    HEIGHT_PIXEL_SIZE, HEIGHT_STEP, IMAGE_PIXEL_SIZE, NORTH, WEST,
};
use swiss_mountains::webp;
use tiff::decoder::{Decoder, DecodingResult};
use zune_jpeg::JpegDecoder;

const RAW: &str = "data/raw";
const OUT: &str = "data";

/// Many summits lie exactly on a border, but the coordinates of the summit and
/// the border line differ by a few metres. A strict test would drop e.g. the
/// Finsteraarhorn (3.2 m off) from the canton of Bern, whose highest peak it is.
/// So a peak this close to a region counts as part of it.
const BORDER_TOLERANCE_M: f64 = 25.0;

/// Region levels, from large to small. The order defines the columns in the csv.
const REGION_TABLES: [&str; 4] = [
    "tlm_landesgebiet",
    "tlm_kantonsgebiet",
    "tlm_bezirksgebiet",
    "tlm_hoheitsgebiet",
];

/// The year of each tile, by the northing and easting of its corner in kilometres.
type TileYears = BTreeMap<(i32, i32), u32>;

fn main() -> Result<()> {
    write_tile_map("ch.swisstopo.swissalti3d.csv", "swissalti3d.txt")?;
    let image_years = write_tile_map("ch.swisstopo.swissimage.csv", "swissimage.txt")?;
    write_peaks(&image_years)?;
    let size = write_surroundings_image()?;
    write_surroundings_heights(size)
}

// --- peaks -------------------------------------------------------------------

#[derive(Debug)]
struct Peak {
    uuid: String,
    easting: i32,
    northing: i32,
    altitude: i32,
    kind: String,
    /// (rank of the naming status, name)
    names: Vec<(u8, String)>,
}

fn write_peaks(image_years: &TileYears) -> Result<()> {
    let peaks = read_peaks(&Path::new(RAW).join("swissNAMES3D_PKT.csv"))?;
    let flights = read_flights(&image_years.values().copied().collect())?;
    let gpkg = Path::new(RAW).join("swissBOUNDARIES3D_1_5_LV95_LN02.gpkg");
    let conn = Connection::open_with_flags(&gpkg, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let levels = REGION_TABLES
        .iter()
        .map(|table| read_regions(&conn, table))
        .collect::<Result<Vec<_>>>()?;

    let mut out = String::from(
        "uuid;e;n;z;kind;name;other_names;land;kanton;bezirk;gemeinde;sun_azimuth;sun_elevation\n",
    );
    for peak in &peaks {
        let point = (f64::from(peak.easting), f64::from(peak.northing));
        let names: Vec<&str> = peak.names.iter().map(|(_, name)| name.as_str()).collect();
        let mut fields = vec![
            peak.uuid.clone(),
            peak.easting.to_string(),
            peak.northing.to_string(),
            peak.altitude.to_string(),
            peak.kind.clone(),
            names[0].to_string(),
            names[1..].join("|"),
        ];
        for regions in &levels {
            let mut matching: Vec<&str> = regions
                .iter()
                .filter(|region| region.contains(point, BORDER_TOLERANCE_M))
                .map(|region| region.name.as_str())
                .collect();
            matching.sort_unstable();
            matching.dedup();
            fields.push(matching.join("|"));
        }
        let tile = (
            peak.northing.div_euclid(1000),
            peak.easting.div_euclid(1000),
        );
        let sun = sun_in_image(point, image_years.get(&tile).copied(), &flights)?;
        fields.extend(sun.map(|angle| format!("{angle:.0}")));
        for field in &fields {
            ensure!(
                !field.contains([';', '\n', '\r', '"']),
                "field {field:?} would need quoting"
            );
        }
        writeln!(out, "{}", fields.join(";"))?;
    }
    save("peaks.csv", &out)?;
    println!("  {} peaks", peaks.len());
    Ok(())
}

/// Reads all summits that have an official name. swissNAMES3D has one row per
/// name, so a peak with names in several languages occurs several times.
fn read_peaks(path: &Path) -> Result<Vec<Peak>> {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(b';')
        .from_path(path)
        .with_context(|| format!("could not open {path:?}, see the top of this file"))?;
    let headers = reader.headers()?.clone();
    let column = |name: &str| {
        headers
            .iter()
            .position(|h| h.trim_start_matches('\u{feff}') == name)
            .with_context(|| format!("no column {name} in {path:?}, is this a git lfs pointer?"))
    };
    let (uuid, kind, name, status) = (
        column("UUID")?,
        column("OBJEKTART")?,
        column("NAME")?,
        column("STATUS")?,
    );
    let (e, n, z) = (column("E")?, column("N")?, column("Z")?);

    let mut peaks: BTreeMap<String, Peak> = BTreeMap::new();
    for record in reader.records() {
        let record = record?;
        if !["Alpiner Gipfel", "Hauptgipfel", "Gipfel"].contains(&&record[kind]) {
            continue;
        }
        let rank = match &record[status] {
            "offiziell" => 0,
            "ueblich" => 1,
            "informell" => 2,
            other => bail!("unknown naming status {other:?}"),
        };
        let id = record[uuid].trim_matches(['{', '}']).to_lowercase();
        let peak = peaks.entry(id.clone()).or_insert(Peak {
            uuid: id,
            easting: record[e].parse()?,
            northing: record[n].parse()?,
            altitude: record[z].parse()?,
            kind: record[kind].to_string(),
            names: vec![],
        });
        peak.names.push((rank, record[name].trim().to_string()));
    }

    let mut peaks: Vec<Peak> = peaks.into_values().collect();
    for peak in &mut peaks {
        peak.names.sort_by_key(|(rank, _)| *rank); // stable: keeps the order of the source
        let mut seen = std::collections::HashSet::new();
        peak.names.retain(|(_, name)| seen.insert(name.clone()));
    }
    peaks.retain(|peak| peak.names[0].0 == 0);
    peaks.sort_by(|a, b| {
        (&a.names[0].1, a.easting, a.northing).cmp(&(&b.names[0].1, b.easting, b.northing))
    });
    Ok(peaks)
}

// --- regions -----------------------------------------------------------------

struct Region {
    name: String,
    rings: Vec<Vec<(f64, f64)>>,
    min: (f64, f64),
    max: (f64, f64),
}

impl Region {
    fn contains(&self, (x, y): (f64, f64), tolerance: f64) -> bool {
        if x < self.min.0 - tolerance
            || x > self.max.0 + tolerance
            || y < self.min.1 - tolerance
            || y > self.max.1 + tolerance
        {
            return false;
        }
        // even-odd rule over all rings, so holes (enclaves) are taken into account
        let mut inside = false;
        let mut distance2 = f64::INFINITY;
        for ring in &self.rings {
            for edge in ring.windows(2) {
                let ((x0, y0), (x1, y1)) = (edge[0], edge[1]);
                if (y0 > y) != (y1 > y) && x < (x1 - x0) * (y - y0) / (y1 - y0) + x0 {
                    inside = !inside;
                }
                let (dx, dy) = (x1 - x0, y1 - y0);
                let length2 = dx * dx + dy * dy;
                let t = if length2 > 0.0 {
                    (((x - x0) * dx + (y - y0) * dy) / length2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                distance2 = distance2.min((x0 + t * dx - x).powi(2) + (y0 + t * dy - y).powi(2));
            }
        }
        inside || distance2 <= tolerance * tolerance
    }
}

fn read_regions(conn: &Connection, table: &str) -> Result<Vec<Region>> {
    let mut statement = conn.prepare(&format!("SELECT name, geom FROM {table}"))?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
    })?;
    let mut regions = vec![];
    for row in rows {
        let (name, geometry) = row?;
        let rings = parse_geopackage_polygons(&geometry)
            .with_context(|| format!("geometry of {name} in {table}"))?;
        let points = || rings.iter().flatten();
        regions.push(Region {
            min: points().fold((f64::MAX, f64::MAX), |m, p| (m.0.min(p.0), m.1.min(p.1))),
            max: points().fold((f64::MIN, f64::MIN), |m, p| (m.0.max(p.0), m.1.max(p.1))),
            name,
            rings,
        });
    }
    Ok(regions)
}

/// Extracts all rings of a (multi)polygon from a GeoPackage geometry blob.
/// Specification: <https://www.geopackage.org/spec/#gpb_format>
fn parse_geopackage_polygons(blob: &[u8]) -> Result<Vec<Vec<(f64, f64)>>> {
    ensure!(blob.starts_with(b"GP"), "not a GeoPackage geometry");
    let envelope = match (blob[3] >> 1) & 7 {
        0 => 0,
        1 => 32,
        2 | 3 => 48,
        4 => 64,
        other => bail!("invalid envelope type {other}"),
    };
    let mut rings = vec![];
    let mut wkb = Wkb(&blob[8 + envelope..]);
    wkb.geometry(&mut rings)?;
    Ok(rings)
}

/// Minimal reader for well-known binary geometries.
struct Wkb<'a>(&'a [u8]);

impl Wkb<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (head, tail) = self
            .0
            .split_first_chunk()
            .context("geometry is truncated")?;
        self.0 = tail;
        Ok(*head)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take()?))
    }

    fn geometry(&mut self, rings: &mut Vec<Vec<(f64, f64)>>) -> Result<()> {
        ensure!(self.take::<1>()? == [1], "only little endian is supported");
        let kind = self.u32()?;
        let dimensions = match kind / 1000 {
            0 => 2,
            1 | 2 => 3,
            3 => 4,
            _ => bail!("invalid geometry type {kind}"),
        };
        match kind % 1000 {
            6 => {
                for _ in 0..self.u32()? {
                    self.geometry(rings)?;
                }
            }
            3 => {
                for _ in 0..self.u32()? {
                    let mut ring = vec![];
                    for _ in 0..self.u32()? {
                        let x = f64::from_le_bytes(self.take()?);
                        let y = f64::from_le_bytes(self.take()?);
                        for _ in 2..dimensions {
                            self.take::<8>()?;
                        }
                        ring.push((x, y));
                    }
                    rings.push(ring);
                }
            }
            _ => bail!("geometry type {kind} is not a polygon"),
        }
        Ok(())
    }
}

// --- sun ---------------------------------------------------------------------

/// Where the sun was when the image of this place was taken: its compass direction and its
/// angle above the horizon, in degrees.
///
/// Which flight an image belongs to is not published. It is most likely the one that passed
/// the closest in the same year. The shadows on the images confirm this: where only one
/// flight is possible, they differ by 2 degrees (median) from this direction.
///
/// But over every tenth peak, there were flights with almost the same route on several days,
/// probably because of clouds. The shadows fit to the last one of them in 64 % of all cases,
/// and to the closest one in 44 %. So the last one is used.
///
/// `flights` have to be ordered by time.
fn sun_in_image(point: (f64, f64), year: Option<u32>, flights: &[Flight]) -> Result<[f64; 2]> {
    /// How much further away a flight with the same route can be than the closest one.
    const TOLERANCE: f64 = 200.0;
    /// The images show up to 2.75 km on both sides of the plane.
    const REACH: f64 = 2750.0;

    let candidates = |year: Option<u32>| {
        flights
            .iter()
            .filter(move |flight| year.is_none_or(|year| year == flight.year))
            .map(|flight| (flight.distance_to(point), flight))
    };
    let closest = |year| {
        let distances = candidates(year).map(|(distance, _)| distance);
        distances.fold(f64::INFINITY, f64::min)
    };
    // Abroad, there is no year. And some are wrong: the image of the Bachtel is from 2023
    // according to its name, but there were only flights in 2022.
    let year = year.filter(|year| closest(Some(*year)) < REACH);
    let limit = closest(year) + TOLERANCE;
    let (_, flight) = candidates(year)
        .rfind(|(distance, _)| *distance <= limit)
        .context("there were no flights")?;
    Ok(flight.sun(point))
}

/// A plane which took images while flying along a straight line.
struct Flight {
    year: u32,
    /// Days since the start of the year.
    day: f64,
    /// Hours since midnight, in UTC.
    hour: f64,
    /// The strip of land on the images: west, south, east, north.
    bounds: [f64; 4],
}

impl Flight {
    /// `id` is e.g. 20210923_0943_12504, which is the date, the time and the camera.
    fn parse(id: &str, feature: &Value) -> Option<Self> {
        let number = |digits: Range<usize>| id.get(digits)?.parse::<f64>().ok();
        let bounds = feature["bbox"].as_array()?.iter().map(Value::as_f64);
        Some(Self {
            year: id.get(0..4)?.parse().ok()?,
            day: (number(4..6)? - 1.0) * 30.44 + number(6..8)?,
            // This is when it started. A typical flight takes a quarter of an hour.
            hour: number(9..11)? + (number(11..13)? + 7.0) / 60.0,
            bounds: bounds.collect::<Option<Vec<_>>>()?.try_into().ok()?,
        })
    }

    /// Distance to the route of the plane, which is in the middle of the strip.
    fn distance_to(&self, (e, n): (f64, f64)) -> f64 {
        let [west, south, east, north] = self.bounds;
        let outside = |value: f64, start: f64, end: f64| (start - value).max(value - end).max(0.0);
        if east - west > north - south {
            outside(e, west, east).hypot(n - (south + north) / 2.0)
        } else {
            outside(n, south, north).hypot(e - (west + east) / 2.0)
        }
    }

    /// The position of the sun. This is a simple formula, but good enough: it is off by less
    /// than a degree.
    fn sun(&self, (e, n): (f64, f64)) -> [f64; 2] {
        // the origin of the coordinates is Bern
        let latitude = (46.95 + (n - 1_200_000.0) / 111_200.0).to_radians();
        let longitude = 7.44 + (e - 2_600_000.0) / 76_000.0;
        // the part of the year since the start of spring, as an angle
        let season = TAU * (self.day - 81.0) / 365.25;
        let declination = 23.44f64.to_radians() * season.sin();
        // the difference between a sundial and a clock in minutes
        let equation_of_time =
            9.87 * (2.0 * season).sin() - 7.53 * season.cos() - 1.5 * season.sin();
        let solar_time = self.hour + longitude / 15.0 + equation_of_time / 60.0;
        let turned = TAU * (solar_time - 12.0) / 24.0; // since noon

        let west = declination.cos() * turned.sin();
        let south =
            latitude.sin() * declination.cos() * turned.cos() - latitude.cos() * declination.sin();
        let up =
            latitude.sin() * declination.sin() + latitude.cos() * declination.cos() * turned.cos();
        [
            180.0 + west.atan2(south).to_degrees(),
            up.asin().to_degrees(),
        ]
    }
}

/// Requests all flights for SWISSIMAGE in the given years, ordered by time.
fn read_flights(years: &BTreeSet<u32>) -> Result<Vec<Flight>> {
    /// The largest possible number of results in a response.
    const LIMIT: usize = 200;
    const SWITZERLAND: [i32; 4] = [2_480_000, 1_070_000, 2_840_000, 1_300_000];
    /// 40 requests per minute are allowed.
    const PAUSE: Duration = Duration::from_millis(1500);

    let mut flights = BTreeMap::new();
    for year in years {
        // The rest of the results could be requested with an offset. But their order is not
        // always the same, so some flights would be missing. That is why the area is split
        // up until everything is in one response.
        let mut areas = vec![SWITZERLAND];
        while let Some([west, south, east, north]) = areas.pop() {
            thread::sleep(PAUSE);
            let url = format!(
                "https://api3.geo.admin.ch/rest/services/api/MapServer/identify\
                ?layers=all:ch.swisstopo.lubis-bildstreifen&timeInstant={year}\
                &geometry={west},{south},{east},{north}&geometryType=esriGeometryEnvelope\
                &sr=2056&tolerance=0&geometryFormat=geojson&limit={LIMIT}"
            );
            let response = ureq::get(&url).call()?.body_mut().read_to_string()?;
            let response: Value = serde_json::from_str(&response)?;
            let features = response["results"]
                .as_array()
                .context("unexpected response")?;
            if features.len() >= LIMIT {
                let (x, y) = ((west + east) / 2, (south + north) / 2);
                areas.extend([
                    [west, south, x, y],
                    [x, south, east, y],
                    [west, y, x, north],
                    [x, y, east, north],
                ]);
                continue;
            }
            for feature in features {
                // the others are for monitoring forests, glaciers etc.
                if feature["properties"]["goal"] == "SWISSIMAGE" {
                    let id = feature["id"].as_str().context("a flight has no id")?;
                    let flight = Flight::parse(id, feature);
                    let flight = flight.with_context(|| format!("invalid flight: {id}"))?;
                    flights.insert(id.to_string(), flight);
                }
            }
        }
    }
    println!("{} flights in {years:?}", flights.len());
    // the ids start with the date and the time
    Ok(flights.into_values().collect())
}

// --- surroundings ------------------------------------------------------------

/// Creates a coarse aerial image of everything that is visible around the mountains, and
/// returns its size in metres. Unlike the detailed tiles, it includes the neighbouring
/// countries.
fn write_surroundings_image() -> Result<(i32, i32)> {
    // from https://wmts.geo.admin.ch/EPSG/2056/1.0.0/WMTSCapabilities.xml
    const LEVEL: u32 = 17;
    const PIXEL_SIZE: i32 = 100;
    const TILE_WIDTH: usize = 256;
    const TILE_SIZE: i32 = PIXEL_SIZE * TILE_WIDTH as i32;
    const FIRST_COLUMN: usize = ((WEST - 2_420_000) / TILE_SIZE) as usize;
    const FIRST_ROW: usize = ((1_350_000 - NORTH) / TILE_SIZE) as usize;
    const COLUMNS: usize = 17;
    const ROWS: usize = 11;

    let columns = COLUMNS * TILE_WIDTH;
    let mut image = vec![U8x3::new([0; 3]); columns * ROWS * TILE_WIDTH];
    for row in 0..ROWS {
        for column in 0..COLUMNS {
            let url = format!(
                "https://wmts.geo.admin.ch/1.0.0/ch.swisstopo.swissimage/default/current/2056\
                /{LEVEL}/{}/{}.jpeg",
                FIRST_COLUMN + column,
                FIRST_ROW + row
            );
            let jpeg = ureq::get(&url).call()?.body_mut().read_to_vec()?;
            let tile = JpegDecoder::new(Cursor::new(jpeg)).decode()?;
            ensure!(tile.len() == TILE_WIDTH * TILE_WIDTH * 3, "unexpected tile");
            for (index, line) in tile.chunks(TILE_WIDTH * 3).enumerate() {
                let start = (row * TILE_WIDTH + index) * columns + column * TILE_WIDTH;
                for (target, color) in image[start..].iter_mut().zip(line.as_chunks().0) {
                    *target = U8x3::new(*color);
                }
            }
        }
    }

    let source = TypedImage::from_pixels(columns as u32, (ROWS * TILE_WIDTH) as u32, image)?;
    let size = [COLUMNS, ROWS].map(|count| count as i32 * TILE_SIZE);
    let [columns, rows] = size.map(|size| (size / IMAGE_PIXEL_SIZE) as usize);
    let mut target = TypedImage::new(columns as u32, rows as u32);
    Resizer::new().resize_typed(&source, &mut target, &ResizeOptions::new())?;
    let pixels: Vec<u8> = target.pixels().iter().flat_map(|pixel| pixel.0).collect();
    // With a lower quality, there are wrong colors around lakes, e.g. pink next to turquoise ones.
    save_image(
        "surroundings.webp",
        &webp::encode(&pixels, columns, rows, 85.0)?,
    )?;
    Ok(size.into())
}

/// Stores the heights from swissALTIRegio for the same area as a grayscale image.
fn write_surroundings_heights((width, height): (i32, i32)) -> Result<()> {
    // the file also contains versions with a lower resolution, this one has 160 m per pixel
    const LEVEL: usize = 3;
    const FILE_WEST: i32 = 2_385_000;
    const FILE_NORTH: i32 = 1_404_000;
    const FILE_WIDTH: i32 = 550_000;

    let mut decoder = Decoder::new(io::BufReader::new(RemoteFile::open(
        "https://data.geo.admin.ch/ch.swisstopo.swissaltiregio/swissaltiregio/\
        swissaltiregio_2056_5728.tif",
    )?))?;
    decoder.seek_to_image(LEVEL)?;
    let (columns, rows) = decoder.dimensions()?;
    let DecodingResult::F32(heights) = decoder.read_image()? else {
        bail!("unexpected type of heights");
    };
    let heights = heights.into_iter().map(F32::new).collect();
    let source = TypedImage::from_pixels(columns, rows, heights)?;
    let pixel_size = f64::from(FILE_WIDTH) / f64::from(columns);
    let [columns, rows] = [width, height].map(|size| (size / HEIGHT_PIXEL_SIZE) as usize);
    let mut target = TypedImage::new(columns as u32, rows as u32);
    // These versions contain single values from the corners of the pixels, and not the average.
    // Without the offset, mountains would be 80 m too far in the south-east.
    let options = ResizeOptions::new().crop(
        f64::from(WEST - FILE_WEST) / pixel_size + 0.5,
        f64::from(FILE_NORTH - NORTH) / pixel_size + 0.5,
        f64::from(width) / pixel_size,
        f64::from(height) / pixel_size,
    );
    Resizer::new().resize_typed(&source, &mut target, &options)?;

    let gray: Vec<u8> = target
        .pixels()
        .iter()
        .flat_map(|height| [(height.0 / HEIGHT_STEP).round() as u8; 3])
        .collect();
    save_image(
        "surroundings_heights.webp",
        &webp::encode(&gray, columns, rows, 90.0)?,
    )
}

fn save_image(name: &str, content: &[u8]) -> Result<()> {
    let path = Path::new(OUT).join(name);
    fs::write(&path, content)?;
    println!("{}: {} KB", path.display(), content.len() / 1000);
    Ok(())
}

/// A large file that is only downloaded where it is read.
struct RemoteFile {
    url: String,
    size: u64,
    position: u64,
    block: (u64, Vec<u8>),
}

impl RemoteFile {
    const BLOCK_SIZE: u64 = 1 << 20;

    fn open(url: &str) -> Result<Self> {
        let response = ureq::head(url).call()?;
        let size = response
            .headers()
            .get("content-length")
            .context("no size")?;
        Ok(Self {
            url: url.to_string(),
            size: size.to_str()?.parse()?,
            position: 0,
            block: (0, vec![]),
        })
    }
}

impl Read for RemoteFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let (start, block) = &self.block;
        let is_loaded = (*start..start + block.len() as u64).contains(&self.position);
        if !is_loaded && self.position < self.size {
            let end = self.size.min(self.position + Self::BLOCK_SIZE) - 1;
            let request =
                ureq::get(&self.url).header("Range", format!("bytes={}-{end}", self.position));
            let block = request
                .call()
                .and_then(|mut response| response.body_mut().read_to_vec());
            self.block = (self.position, block.map_err(io::Error::other)?);
        }
        let (start, block) = &self.block;
        let mut rest = block.get((self.position - start) as usize..).unwrap_or(&[]);
        let count = rest.read(buffer)?;
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for RemoteFile {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        let (base, offset) = match target {
            SeekFrom::Start(position) => (position, 0),
            SeekFrom::Current(offset) => (self.position, offset),
            SeekFrom::End(offset) => (self.size, offset),
        };
        self.position = base
            .checked_add_signed(offset)
            .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

// --- tiles -------------------------------------------------------------------

/// Turns a list of download urls into a map of Switzerland with one character per
/// square kilometre, which tells in what year the current tile was recorded. All
/// other parts of the url are the same for every tile.
fn write_tile_map(source: &str, target: &str) -> Result<TileYears> {
    let path = Path::new(RAW).join(source);
    let urls = fs::read_to_string(&path)
        .with_context(|| format!("could not open {path:?}, see the top of this file"))?;
    let mut tiles = TileYears::new();
    for url in urls.lines().filter(|line| !line.trim().is_empty()) {
        // e.g. .../swissalti3d_2019_2501-1120/swissalti3d_2019_2501-1120_2_2056_5728.xyz.zip
        let item = url.rsplit('/').nth(1).context("unexpected url")?;
        let mut parts = item.rsplit('_');
        let (e, n) = parts
            .next()
            .and_then(|coordinates| coordinates.split_once('-'))
            .with_context(|| format!("no coordinates in {url}"))?;
        let year = parts.next().with_context(|| format!("no year in {url}"))?;
        let (e, n, year): (i32, i32, u32) = (e.parse()?, n.parse()?, year.parse()?);
        let newest = tiles.entry((n, e)).or_insert(year);
        *newest = year.max(*newest);
    }
    ensure!(!tiles.is_empty(), "{path:?} contains no tiles");

    let (east, north) = (|| tiles.keys().map(|k| k.1), || tiles.keys().map(|k| k.0));
    let (e_min, e_max) = (east().min().unwrap(), east().max().unwrap());
    let (n_min, n_max) = (north().min().unwrap(), north().max().unwrap());
    // the first line contains the coordinates of the top left character
    let mut out = format!("{e_min} {n_max}\n");
    for n in (n_min..=n_max).rev() {
        let row: String = (e_min..=e_max)
            .map(|e| match tiles.get(&(n, e)) {
                // 0-9: 2010-2019, a-z: 2020-2045
                Some(year) => char::from_digit(year - 2010, 36).expect("year out of range"),
                None => '.',
            })
            .collect();
        out.push_str(row.trim_end_matches('.'));
        out.push('\n');
    }
    save(target, &out)?;
    println!("  {} tiles", tiles.len());
    Ok(tiles)
}

fn save(name: &str, content: &str) -> Result<()> {
    let path = Path::new(OUT).join(name);
    fs::write(&path, content)?;
    println!("{}: {} KB", path.display(), content.len() / 1000);
    Ok(())
}
