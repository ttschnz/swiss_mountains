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

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::{bail, ensure, Context, Result};
use rusqlite::{Connection, OpenFlags};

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

fn main() -> Result<()> {
    write_peaks()?;
    write_tile_map("ch.swisstopo.swissalti3d.csv", "swissalti3d.txt")?;
    write_tile_map("ch.swisstopo.swissimage.csv", "swissimage.txt")?;
    Ok(())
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

fn write_peaks() -> Result<()> {
    let peaks = read_peaks(&Path::new(RAW).join("swissNAMES3D_PKT.csv"))?;
    let gpkg = Path::new(RAW).join("swissBOUNDARIES3D_1_5_LV95_LN02.gpkg");
    let conn = Connection::open_with_flags(&gpkg, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let levels = REGION_TABLES
        .iter()
        .map(|table| read_regions(&conn, table))
        .collect::<Result<Vec<_>>>()?;

    let mut out = String::from("uuid;e;n;z;kind;name;other_names;land;kanton;bezirk;gemeinde\n");
    for peak in &peaks {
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
            let point = (peak.easting as f64, peak.northing as f64);
            let mut matching: Vec<&str> = regions
                .iter()
                .filter(|region| region.contains(point, BORDER_TOLERANCE_M))
                .map(|region| region.name.as_str())
                .collect();
            matching.sort_unstable();
            matching.dedup();
            fields.push(matching.join("|"));
        }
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

// --- tiles -------------------------------------------------------------------

/// Turns a list of download urls into a map of Switzerland with one character per
/// square kilometre, which tells in what year the current tile was recorded. All
/// other parts of the url are the same for every tile.
fn write_tile_map(source: &str, target: &str) -> Result<()> {
    let path = Path::new(RAW).join(source);
    let urls = fs::read_to_string(&path)
        .with_context(|| format!("could not open {path:?}, see the top of this file"))?;
    let mut tiles: BTreeMap<(i32, i32), u32> = BTreeMap::new();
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
    Ok(())
}

fn save(name: &str, content: &str) -> Result<()> {
    let path = Path::new(OUT).join(name);
    fs::write(&path, content)?;
    println!("{}: {} KB", path.display(), content.len() / 1000);
    Ok(())
}
