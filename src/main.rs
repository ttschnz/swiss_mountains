use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use clap::{ArgGroup, Parser};
use clap_num::si_number;
use env_logger::fmt::TimestampPrecision;
use log::{info, warn};

use swiss_mountains::anki::create_deck;
use swiss_mountains::export::{export, required_tiles, Format, Settings};
use swiss_mountains::files::slug;
use swiss_mountains::map::MapStore;
use swiss_mountains::peaks::{self, Peak, PeakKind, RegionType};
use swiss_mountains::terrain::Resolution;
use swiss_mountains::tiles::TileStore;

/// Creates Anki decks to learn the names of Swiss mountains
#[derive(Parser, Debug)]
#[command(version, about)]
#[command(group(ArgGroup::new("selection").required(true).multiple(true)))]
struct Cli {
    /// Only peaks in this region, e.g. Bern
    #[arg(short = 'r', long = "region", group = "selection")]
    region_name: Option<String>,

    /// Type of region (country, canton, district or municipality)
    #[arg(short = 't', long, default_value_t = RegionType::Kantonsgebiet)]
    region_type: RegionType,

    /// Only peaks whose name contains this. Can be used several times
    #[arg(long = "name", group = "selection")]
    names: Vec<String>,

    /// Only the peak which is closest to this LV95 east coordinate
    #[arg(
        long = "peak_x",
        group = "selection",
        requires = "peak_y",
        conflicts_with_all = ["region_name", "names"]
    )]
    peak_x: Option<i32>,

    /// Only the peak which is closest to this LV95 north coordinate
    #[arg(long = "peak_y", requires = "peak_x")]
    peak_y: Option<i32>,

    /// Only peaks of this type [default: all]
    #[arg(long)]
    kind: Vec<PeakKind>,

    /// Number of mountains that should be processed at once
    #[arg(short = 'n', long = "batch_size", requires = "batch_index")]
    batch_size: Option<usize>,

    /// Index of the batch that should be processed, starting with 0
    #[arg(short = 'i', long = "batch_index", requires = "batch_size")]
    batch_index: Option<usize>,

    /// Only print the selected peaks
    #[arg(long)]
    list: bool,

    /// What to put on the cards
    #[arg(short, long, value_enum, default_value_t = Format::Viewer)]
    format: Format,

    /// Width of pictures in pixels
    #[arg(short = 'x', long, default_value_t = 1000, value_parser = si_number::<u16>)]
    width: u16,

    /// Height of pictures in pixels
    #[arg(short = 'y', long, default_value_t = 625, value_parser = si_number::<u16>)]
    height: u16,

    /// Number of points per dimension (mesh density)
    #[arg(short, long, default_value_t = 500)]
    sampling: u16,

    /// Size of the aerial image on the terrain in pixels
    #[arg(long, default_value_t = 1536, value_parser = si_number::<u16>)]
    texture: u16,

    /// Number of pictures of an animation
    #[arg(long, default_value_t = 120)]
    frames: u16,

    /// Duration of a full turn in an animation
    #[arg(long, default_value_t = 12.0)]
    seconds: f32,

    /// File to create [default: mountains_<region or name>.apkg]
    #[arg(long)]
    output: Option<PathBuf>,

    /// Show the file in the file manager when done
    #[arg(long)]
    show: bool,

    /// Where to keep downloaded data
    #[arg(long = "cache_dir", default_value = "cache")]
    cache_directory: PathBuf,

    /// Where to keep the files for the cards. Existing ones are used again
    #[arg(long = "render_dir", default_value = "renders")]
    render_directory: PathBuf,

    /// Do not download anything, only use what is there already
    #[arg(short, long)]
    offline: bool,

    /// Number of files to download at the same time
    #[arg(long = "download_thread_count", default_value_t = 16)]
    download_threads: usize,

    /// Verbosity
    #[arg(short = 'l', long = "log_level", default_value_t = log::LevelFilter::Info)]
    log_level: log::LevelFilter,
}

/// The peaks to export, and how to call them.
#[derive(Debug, PartialEq)]
struct Selection {
    peaks: Vec<&'static Peak>,
    deck_name: String,
    file_name: String,
}

impl Cli {
    fn select(&self) -> Result<Selection> {
        let mut peaks: Vec<&Peak> = peaks::all()
            .iter()
            .filter(|peak| self.kind.is_empty() || self.kind.contains(&peak.kind))
            .collect();
        let mut deck_name = "Mountains".to_string();
        let mut file_name = "mountains".to_string();

        if let (Some(x), Some(y)) = (self.peak_x, self.peak_y) {
            let closest = peaks
                .into_iter()
                .min_by(|a, b| a.distance_to(x, y).total_cmp(&b.distance_to(x, y)))
                .context("there are no such peaks")?;
            if let Some(canton) = closest.regions(RegionType::Kantonsgebiet).next() {
                deck_name += &format!("::{canton}");
            }
            // not the name of the canton, to not replace the deck with all of its peaks
            file_name += &format!("_{}", slug(closest.name));
            peaks = vec![closest];
        }
        if let Some(region) = &self.region_name {
            let region = find_region(region, self.region_type)?;
            peaks.retain(|peak| peak.is_in(self.region_type, region));
            deck_name += &format!("::{region}");
            file_name += &format!("_{region}");
        }
        if !self.names.is_empty() {
            peaks.retain(|peak| self.names.iter().any(|name| peak.name_contains(name)));
            for name in &self.names {
                ensure!(
                    peaks.iter().any(|peak| peak.name_contains(name)),
                    "there is no peak called {name}"
                );
            }
            file_name += &match self.names.as_slice() {
                names if names.len() > 3 => "_selection".to_string(),
                names => names
                    .iter()
                    .map(|name| format!("_{}", slug(name)))
                    .collect(),
            };
        }
        if let (Some(size), Some(index)) = (self.batch_size, self.batch_index) {
            ensure!(size > 0, "batches can not be empty");
            let batches = peaks.len().div_ceil(size);
            peaks = match peaks.chunks(size).nth(index) {
                Some(batch) => batch.to_vec(),
                None => bail!(
                    "there is no batch {index}, only 0 to {}",
                    batches.max(1) - 1
                ),
            };
            file_name += &format!("_{index}");
        }
        ensure!(!peaks.is_empty(), "there are no such peaks");
        Ok(Selection {
            peaks,
            deck_name,
            file_name: file_name + ".apkg",
        })
    }

    fn settings(&self) -> Result<Settings> {
        // this is the maximum of WebP
        let size = 1..=16383;
        ensure!(
            size.contains(&self.width) && size.contains(&self.height),
            "the size of pictures has to be between 1 and 16383"
        );
        // there is a value every 2 m, and at least 4 km are shown
        ensure!(
            (10..=2000).contains(&self.sampling),
            "the number of points has to be between 10 and 2000"
        );
        // some phones do not support larger ones
        ensure!(
            (1..=4096).contains(&self.texture),
            "the size of the aerial image has to be between 1 and 4096"
        );
        ensure!(self.frames > 0, "an animation needs at least one picture");
        ensure!(
            (0.1..=3600.0).contains(&self.seconds),
            "the duration has to be between 0.1 s and one hour"
        );
        Ok(Settings {
            format: self.format,
            resolution: Resolution {
                grid: self.sampling.into(),
                texture: self.texture.into(),
            },
            width: self.width.into(),
            height: self.height.into(),
            frames: self.frames.into(),
            seconds: self.seconds,
        })
    }
}

/// Finds the official spelling of a region.
fn find_region(name: &str, region_type: RegionType) -> Result<&'static str> {
    let names = peaks::region_names(region_type);
    if let Some(region) = names
        .iter()
        .find(|n| n.to_lowercase() == name.to_lowercase())
    {
        return Ok(region);
    }
    let similar: Vec<&str> = names
        .iter()
        .filter(|region| slug(region).contains(&slug(name)))
        .copied()
        .collect();
    match similar.as_slice() {
        [] if names.len() > 200 => bail!("there are no peaks in a {region_type} called {name}"),
        [] => bail!(
            "there are no peaks in a {region_type} called {name}, only in {}",
            names.into_iter().collect::<Vec<_>>().join(", ")
        ),
        [region] => Ok(region),
        _ => bail!("{name} could be any of {}", similar.join(", ")),
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    env_logger::Builder::new()
        .format_timestamp(Some(TimestampPrecision::Millis))
        .filter_level(cli.log_level)
        // the libraries below only write what they receive
        .filter_module("ureq", log::LevelFilter::Info)
        .filter_module("ureq_proto", log::LevelFilter::Info)
        .filter_module("rustls", log::LevelFilter::Info)
        .init();

    let selection = cli.select()?;
    if cli.list {
        for peak in &selection.peaks {
            print_peak(peak);
        }
        return Ok(());
    }
    let settings = cli.settings()?;
    let (cache, threads) = (&cli.cache_directory, cli.download_threads);
    let (store, maps) = if cli.offline {
        (TileStore::offline(cache), MapStore::offline(cache))
    } else {
        (
            TileStore::new(cache, threads),
            MapStore::new(cache, threads),
        )
    };

    info!(
        "{} peaks for {}",
        selection.peaks.len(),
        selection.deck_name
    );
    store.fetch(required_tiles(&selection.peaks, &settings));
    maps.fetch(&selection.peaks);
    let cards = export(
        &selection.peaks,
        &store,
        &maps,
        &settings,
        &cli.render_directory,
    );
    ensure!(!cards.is_empty(), "all peaks failed");

    let target = cli
        .output
        .as_deref()
        .unwrap_or(Path::new(&selection.file_name));
    create_deck(&selection.deck_name, &cards, target, &cli.render_directory)?;
    let megabytes = target.metadata()?.len() as f64 / 1e6;
    info!("created {} ({megabytes:.1} MB)", target.display());
    if cli.show {
        showfile::show_path_in_file_manager(std::path::absolute(target)?);
    }

    let without_map = cards.iter().filter(|card| card.map.is_empty()).count();
    if without_map > 0 {
        warn!("{without_map} peaks have no map, see above");
    }
    let failed = selection.peaks.len() - cards.len();
    ensure!(
        failed == 0,
        "{failed} peaks are missing in the deck, see above"
    );
    Ok(())
}

fn print_peak(peak: &Peak) {
    let names: Vec<&str> = std::iter::once(peak.name)
        .chain(peak.other_names.iter().copied())
        .collect();
    println!(
        "{} ({} m, {}/{}, {})",
        names.join(" / "),
        peak.altitude,
        peak.easting,
        peak.northing,
        peak.regions(RegionType::Hoheitsgebiet)
            .chain(peak.regions(RegionType::Kantonsgebiet))
            .collect::<Vec<_>>()
            .join(", ")
    );
}

#[cfg(test)]
mod test {
    use super::*;

    fn select(arguments: &str) -> Result<Selection> {
        let arguments = arguments.split(' ').filter(|argument| !argument.is_empty());
        Cli::try_parse_from(std::iter::once("test").chain(arguments))?.select()
    }

    #[test]
    fn selects_regions() {
        let bern = select("--region bern").unwrap();
        assert_eq!(bern.deck_name, "Mountains::Bern");
        assert_eq!(bern.file_name, "mountains_Bern.apkg");
        assert!(bern.peaks.len() > 700);
        assert!(bern.peaks.iter().any(|peak| peak.name == "Finsteraarhorn"));

        let grindelwald = select("-r Grindelwald -t hoheitsgebiet").unwrap();
        assert!(grindelwald.peaks.iter().any(|peak| peak.name == "Eiger"));
        assert!(grindelwald.peaks.len() < 100);

        let main = select("-r Bern --kind alpiner-gipfel --kind hauptgipfel").unwrap();
        assert!(main.peaks.len() < bern.peaks.len());
    }

    #[test]
    fn finds_regions_with_similar_names() {
        let kantonsgebiet = RegionType::Kantonsgebiet;
        assert_eq!(
            find_region("GRAUBÜNDEN", kantonsgebiet).unwrap(),
            "Graubünden"
        );
        assert_eq!(
            find_region("Graubuenden", kantonsgebiet).unwrap(),
            "Graubünden"
        );
        assert_eq!(find_region("gallen", kantonsgebiet).unwrap(), "St. Gallen");
        let error = |name| find_region(name, kantonsgebiet).unwrap_err().to_string();
        assert!(error("Appenzell").contains("Appenzell Ausserrhoden, Appenzell Innerrhoden"));
        assert!(error("Wallis").contains("Valais"));
    }

    #[test]
    fn selects_names() {
        let peaks = select("--region Bern --name niesen").unwrap();
        assert_eq!(peaks.peaks.len(), 2);
        assert_eq!(peaks.file_name, "mountains_Bern_niesen.apkg");
        // other names count as well
        assert_eq!(
            select("--name cervino").unwrap().peaks[0].name,
            "Matterhorn"
        );
        assert!(select("--name xyz").is_err());

        let peaks = select("--name matterhorn --name eiger").unwrap();
        assert_eq!(peaks.file_name, "mountains_matterhorn_eiger.apkg");
        assert!(peaks.peaks.iter().any(|peak| peak.name == "Eiger"));
        assert!(peaks.peaks.iter().any(|peak| peak.name == "Matterhorn"));
        assert!(select("--name matterhorn --name xyz").is_err());
        let peaks = select("--name a --name b --name c --name d").unwrap();
        assert_eq!(peaks.file_name, "mountains_selection.apkg");
    }

    #[test]
    fn selects_the_closest_peak() {
        let niesen = select("--peak_x 2616300 --peak_y 1166200").unwrap();
        assert_eq!(niesen.peaks.len(), 1);
        assert_eq!(niesen.peaks[0].name, "Niesen");
        assert_eq!(niesen.deck_name, "Mountains::Bern");
        // must not replace the deck of the whole canton
        assert_eq!(niesen.file_name, "mountains_niesen.apkg");
    }

    #[test]
    fn splits_into_batches() {
        let all = select("-r Uri").unwrap().peaks;
        let mut batches = vec![];
        for index in 0..all.len().div_ceil(50) {
            let batch = select(&format!("-r Uri -n 50 -i {index}")).unwrap();
            assert_eq!(batch.file_name, format!("mountains_Uri_{index}.apkg"));
            batches.extend(batch.peaks);
        }
        assert_eq!(batches, all);
        assert!(select("-r Uri -n 50 -i 1000").is_err());
        assert!(select("-r Uri -n 0 -i 0").is_err());
    }

    #[test]
    fn rejects_incomplete_arguments() {
        assert!(select("").is_err());
        assert!(select("--list").is_err());
        assert!(select("--peak_x 2616300").is_err());
        assert!(select("--peak_y 1166200").is_err());
        assert!(select("--region Bern --peak_x 2616300 --peak_y 1166200").is_err());
        assert!(select("--region Bern --batch_size 10").is_err());
    }

    #[test]
    fn checks_settings() {
        let settings = |arguments: &str| {
            let arguments = arguments.split(' ');
            let start = ["test", "--region", "Bern"].into_iter();
            Cli::try_parse_from(start.chain(arguments))?.settings()
        };
        assert_eq!(settings("--texture 2k").unwrap().resolution.texture, 2000);
        assert_eq!(settings("-f webp").unwrap().format, Format::Webp);
        assert!(settings("--frames 0").is_err());
        assert!(settings("--width 0").is_err());
        assert!(settings("--height 20000").is_err());
        assert!(settings("--sampling 1").is_err());
        assert!(settings("--sampling 5000").is_err());
        assert!(settings("--texture 8k").is_err());
        assert!(settings("--seconds nan").is_err());
    }
}
