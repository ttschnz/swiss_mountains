//! Creates the files for the cards.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Instant;

use anyhow::Result;
use clap::ValueEnum;
use log::{debug, error, info, warn};
use rayon::prelude::*;

use crate::anki::{self, Card};
use crate::camera::Orbit;
use crate::files::{fingerprint, slug, write_atomically};
use crate::map::{self, MapStore};
use crate::mesh::Mesh;
use crate::peaks::Peak;
use crate::progress::Progress;
use crate::render::{render, Scene};
use crate::sky::Sky;
use crate::surroundings::Surroundings;
use crate::terrain::{Area, Patch, Resolution};
use crate::tiles::{TileRequest, TileStore};
use crate::{viewer, webp};

/// Limits how much is done in parallel. The largest part are the pixels while drawing a
/// picture, and the aerial images before they are scaled down.
const MAX_MEMORY: u64 = 4 << 30;
const MEMORY_PER_PIXEL: u64 = 50;
const MEMORY_PER_PEAK: u64 = 100 << 20;

/// How much terrain is shown around a peak: the radius in metres per metre of altitude.
const RADIUS_PER_ALTITUDE: i32 = 2;
/// The compass direction of the first picture. The viewer starts with the same.
const START_HEADING: f32 = 270.0;

/// How many of the other peaks can be labelled. The viewer leaves out some of them if there
/// is not enough space.
const MAX_NEIGHBOURS: usize = 8;
/// How far away they can be, as a part of the radius. The terrain ends shortly after that.
const NEIGHBOUR_DISTANCE: f64 = 0.99;

/// Quality of the compressed images, from 0 to 100.
const TEXTURE_QUALITY: f32 = 75.0;
const PICTURE_QUALITY: f32 = 80.0;
const ANIMATION_QUALITY: f32 = 65.0;
const MAP_QUALITY: f32 = 75.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// Terrain that is drawn on the device (needs scripts and WebGL, otherwise there is
    /// only a picture)
    Viewer,
    /// Animated image (works everywhere, but is about 6 times larger)
    Webp,
}

/// Everything that has an influence on the content of the files.
#[derive(Debug, Clone)]
pub struct Settings {
    pub format: Format,
    pub resolution: Resolution,
    /// Size of pictures in pixels.
    pub width: usize,
    pub height: usize,
    /// Number of pictures of an animation.
    pub frames: usize,
    /// Duration of a whole turn in an animation.
    pub seconds: f32,
}

impl Settings {
    /// Identifies files that were created by this version with the same settings.
    fn fingerprint(&self) -> String {
        let version = env!("CARGO_PKG_VERSION");
        format!("{:016x}", fingerprint(format!("{version} {self:?}")))[..8].to_string()
    }

    /// How many threads can be used without running out of memory.
    fn threads(&self) -> usize {
        let pixels = self.width as u64 * self.height as u64;
        let limit = MAX_MEMORY / (MEMORY_PER_PEAK + MEMORY_PER_PIXEL * pixels);
        thread::available_parallelism()
            .map_or(4, usize::from)
            .min(limit as usize)
            .max(1)
    }
}

/// The part of the terrain which is shown for a peak.
fn area(peak: &Peak) -> Area {
    Area {
        easting: peak.easting,
        northing: peak.northing,
        radius: RADIUS_PER_ALTITUDE * peak.altitude,
    }
}

/// The peaks which are labelled, starting with the one the card is about.
fn labelled_peaks(peak: &Peak) -> Vec<&Peak> {
    let distance = NEIGHBOUR_DISTANCE * f64::from(area(peak).radius);
    let neighbours = peak.neighbours(distance);
    std::iter::once(peak)
        .chain(neighbours.into_iter().take(MAX_NEIGHBOURS))
        .collect()
}

/// All tiles that are necessary to show these peaks.
pub fn required_tiles(peaks: &[&Peak], settings: &Settings) -> Vec<TileRequest> {
    let requests = peaks.iter().map(|peak| area(peak));
    requests
        .flat_map(|area| area.requests(settings.resolution))
        .collect()
}

/// Creates the files for all peaks in the given directory, or uses the existing ones.
///
/// Returns the cards in the same order. Peaks that fail are reported and left out.
pub fn export<'a>(
    peaks: &[&'a Peak],
    store: &TileStore,
    maps: &MapStore,
    settings: &Settings,
    directory: &Path,
) -> Vec<Card<'a>> {
    let start = Instant::now();
    let progress = Progress::new("exporting peaks", peaks.len());
    let threads = settings.threads();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .expect("threads can be created");
    let next = AtomicUsize::new(0);
    let cards = Mutex::new(vec![]);
    // Rayon would start with further peaks while one of them is waiting for something, so
    // there could be any number of them in memory. That is why there are normal threads
    // for the peaks, while everything that is parallel within a peak uses rayon.
    thread::scope(|scope| {
        for _ in 0..threads.min(peaks.len()) {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(peak) = peaks.get(index) else { break };
                match export_peak(peak, store, settings, directory, &pool) {
                    Ok(mut card) => {
                        // the card is useful without a map as well
                        if let Err(error) = add_map(&mut card, maps, settings, directory) {
                            warn!("there is no map for {}: {error:#}", peak.name);
                        }
                        cards.lock().unwrap().push((index, card));
                    }
                    Err(error) => error!("{} is not possible: {error:#}", peak.name),
                }
                progress.step();
            });
        }
    });
    let mut cards = cards.into_inner().unwrap();
    cards.sort_by_key(|(index, _)| *index);
    info!(
        "exported {} of {} peaks in {:.1} s",
        cards.len(),
        peaks.len(),
        start.elapsed().as_secs_f32()
    );
    cards.into_iter().map(|(_, card)| card).collect()
}

/// How the names of all files for a peak start.
fn file_name(peak: &Peak, settings: &Settings) -> String {
    format!(
        "{}_{}_{}_{}",
        slug(peak.name),
        peak.easting,
        peak.northing,
        settings.fingerprint()
    )
}

fn export_peak<'a>(
    peak: &'a Peak,
    store: &TileStore,
    settings: &Settings,
    directory: &Path,
    pool: &rayon::ThreadPool,
) -> Result<Card<'a>> {
    let name = file_name(peak, settings);
    let file = |extension: &str| directory.join(format!("{name}.{extension}"));
    let picture = file("webp");
    let terrain = (settings.format == Format::Viewer).then(|| file("js"));
    let view = anki::view(&picture, terrain.as_deref())?;
    let media: Vec<PathBuf> = [Some(picture.clone()), terrain.clone()]
        .into_iter()
        .flatten()
        .collect();
    let card = Card {
        peak,
        view,
        map: String::new(),
        media,
    };
    if card.media.iter().all(|path| path.is_file()) {
        debug!("using the existing files of {}", peak.name);
        return Ok(card);
    }

    let start = Instant::now();
    let patch = Patch::load(store, area(peak), settings.resolution)?;
    let loaded = Instant::now();
    let mesh = Mesh::new(&patch);
    let scene = Scene {
        patch: &patch,
        mesh: &mesh,
        surroundings: &Surroundings::new(&patch, &mesh),
        sky: &Sky::new(peak.sun),
    };
    if let Some(terrain) = terrain {
        let peaks = labelled_peaks(peak);
        let script = viewer::scene(
            &patch,
            scene.surroundings,
            peak.sun,
            &peaks,
            TEXTURE_QUALITY,
        )?;
        write_atomically(&terrain, script.as_bytes())?;
        write_atomically(&picture, &draw_picture(&scene, settings)?)?;
    } else {
        let animation = pool.install(|| draw_animation(&scene, settings))?;
        write_atomically(&picture, &animation)?;
    }
    debug!(
        "{}: loaded in {:.0?}, exported in {:.0?}",
        peak.name,
        loaded - start,
        loaded.elapsed()
    );
    Ok(card)
}

/// Adds the surroundings on the national map. Like all files, it is only created once.
fn add_map(card: &mut Card, maps: &MapStore, settings: &Settings, directory: &Path) -> Result<()> {
    let path = directory.join(format!("{}_map.webp", file_name(card.peak, settings)));
    if !path.is_file() {
        let section = maps.section(card.peak)?;
        let section = webp::encode(&section, map::WIDTH, map::WIDTH, MAP_QUALITY)?;
        write_atomically(&path, &section)?;
    }
    card.map = anki::view(&path, None)?;
    card.media.push(path);
    Ok(())
}

fn draw_picture(scene: &Scene, settings: &Settings) -> Result<Vec<u8>> {
    let (width, height) = (settings.width, settings.height);
    let view = Orbit::new(scene.mesh, width as f32 / height as f32).facing(START_HEADING);
    let picture = render(scene, &view, width, height);
    webp::encode(&picture, width, height, PICTURE_QUALITY)
}

fn draw_animation(scene: &Scene, settings: &Settings) -> Result<Vec<u8>> {
    let (width, height) = (settings.width, settings.height);
    let orbit = Orbit::new(scene.mesh, width as f32 / height as f32);
    let frames = (0..settings.frames)
        .into_par_iter()
        .map(|frame| {
            let turned = frame as f32 / settings.frames as f32;
            let view = orbit.facing(START_HEADING - 360.0 * turned);
            let picture = render(scene, &view, width, height);
            webp::encode(&picture, width, height, ANIMATION_QUALITY)
        })
        .collect::<Result<Vec<_>>>()?;
    let milliseconds = (settings.seconds * 1000.0 / settings.frames as f32).round() as u32;
    webp::animation(&frames, width, height, milliseconds)
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::peaks;
    use crate::tiles::{synthetic, Tile};
    use std::collections::BTreeSet;
    use std::fs;
    use std::time::SystemTime;

    fn settings(format: Format) -> Settings {
        Settings {
            format,
            resolution: Resolution {
                grid: 30,
                texture: 40,
            },
            width: 80,
            height: 50,
            frames: 3,
            seconds: 1.5,
        }
    }

    /// Two low peaks close to each other, to get along with few tiles, and one for which
    /// there are none.
    fn peaks() -> [&'static Peak; 3] {
        let lowest = peaks::all().iter().min_by_key(|peak| peak.altitude);
        let lowest = lowest.unwrap();
        let neighbour = peaks::all()
            .iter()
            .filter(|peak| peak.uuid != lowest.uuid && peak.altitude < 1500)
            .min_by_key(|peak| peak.distance_to(lowest.easting, lowest.northing) as i64);
        let far_away = peaks::all().iter().find(|peak| peak.name == "Matterhorn");
        [lowest, far_away.unwrap(), neighbour.unwrap()]
    }

    fn store(directory: &Path, settings: &Settings) -> TileStore {
        let [first, _, second] = peaks();
        let tiles: BTreeSet<Tile> = required_tiles(&[first, second], settings)
            .iter()
            .map(|request| request.tile)
            .collect();
        let height =
            |e: f64, n: f64| (800.0 + (e / 500.0).sin() * 100.0 + (n / 300.0).cos()) as f32;
        synthetic::store(directory, tiles, height, |_, _| [90, 120, 60])
    }

    fn maps(directory: &Path) -> MapStore {
        map::synthetic::store(directory, &peaks(), |_, _| [200, 220, 190])
    }

    #[test]
    fn exports_all_peaks_that_are_possible() {
        let directory = tempfile::tempdir().unwrap();
        let settings = settings(Format::Viewer);
        let cache = directory.path().join("cache");
        let store = store(&cache, &settings);
        let target = directory.path().join("renders");
        let cards = export(&peaks(), &store, &maps(&cache), &settings, &target);
        // the one without tiles is left out, and the order stays the same
        let uuids: Vec<_> = cards.iter().map(|card| card.peak.uuid).collect();
        assert_eq!(uuids, [peaks()[0].uuid, peaks()[2].uuid]);
        for card in &cards {
            let [picture, terrain, map] = card.media.as_slice() else {
                panic!("there should be three files");
            };
            assert!(fs::read(picture).unwrap().starts_with(b"RIFF"));
            let terrain = fs::read_to_string(terrain).unwrap();
            assert!(terrain.starts_with("window.swissMountainsScene="));
            let position = format!(r#""position":[0,0,{}]"#, card.peak.altitude);
            assert!(terrain.contains(&position), "it should be labelled");
            let name = map.file_name().unwrap().to_str().unwrap();
            assert_eq!(card.map, format!(r#"<img src="{name}">"#));
            let map = fs::read(map).unwrap();
            let map = ::webp::Decoder::new(&map).decode().unwrap();
            assert_eq!((map.width(), map.height()), (800, 800));
        }
        assert_eq!(fs::read_dir(&target).unwrap().count(), 6);

        // nothing is done again
        let modified = |card: &Card| -> SystemTime {
            let metadata = fs::metadata(&card.media[0]).unwrap();
            metadata.modified().unwrap()
        };
        let before = modified(&cards[0]);
        let offline = TileStore::offline("does/not/exist");
        let no_maps = MapStore::offline("does/not/exist");
        let again = export(&peaks(), &offline, &no_maps, &settings, &target);
        assert_eq!(again.len(), 2);
        assert_eq!(modified(&again[0]), before);
        assert_eq!(again[0].media, cards[0].media);

        // unless something else is requested
        let mut other = settings.clone();
        other.resolution.texture = 41;
        assert!(export(&peaks(), &offline, &no_maps, &other, &target).is_empty());
    }

    #[test]
    fn maps_are_optional() {
        let directory = tempfile::tempdir().unwrap();
        let settings = settings(Format::Viewer);
        let cache = directory.path().join("cache");
        let store = store(&cache, &settings);
        let export = |maps| export(&peaks()[..1], &store, &maps, &settings, directory.path());
        let card = &export(MapStore::offline("does/not/exist"))[0];
        assert_eq!(card.map, "");
        assert_eq!(card.media.len(), 2);
        // they are added as soon as they are available
        let card = &export(maps(&cache))[0];
        assert!(card.map.contains("_map.webp"));
        assert_eq!(card.media.len(), 3);
    }

    #[test]
    fn exports_animations() {
        let directory = tempfile::tempdir().unwrap();
        let settings = settings(Format::Webp);
        let cache = directory.path().join("cache");
        let store = store(&cache, &settings);
        let target = directory.path();
        let cards = export(&peaks()[..1], &store, &maps(&cache), &settings, target);
        let [animation, _map] = cards[0].media.as_slice() else {
            panic!("there should be only two files");
        };
        let animation = fs::read(animation).unwrap();
        let animation = ::webp::AnimDecoder::new(&animation).decode().unwrap();
        assert_eq!(animation.len(), 3);
        assert_eq!(animation.get_frame(2).unwrap().get_time_ms(), 1500);
        assert!(!cards[0].view.contains("source"));
    }

    #[test]
    fn labels_are_on_the_terrain() {
        let labels = |name: &str| {
            let peak = peaks::all().iter().find(|peak| peak.name == name).unwrap();
            let labels = labelled_peaks(peak);
            let Area {
                easting,
                northing,
                radius,
            } = area(peak);
            for label in &labels {
                assert!(label.distance_to(easting, northing) < radius.into());
            }
            labels.iter().map(|peak| peak.name).collect::<Vec<_>>()
        };
        let eiger = labels("Eiger");
        assert_eq!(eiger[0], "Eiger");
        assert_eq!(eiger.len(), 1 + MAX_NEIGHBOURS);
        // It is almost at the border there, but still the largest one that is visible.
        assert_eq!(labels("Tschuggen")[1], "Eiger");
        assert_eq!(labels("Napf"), ["Napf"]);
    }

    #[test]
    fn large_pictures_use_fewer_threads() {
        let mut settings = settings(Format::Webp);
        let all = settings.threads();
        (settings.width, settings.height) = (8000, 4000);
        assert!(settings.threads() <= 2);
        (settings.width, settings.height) = (16_000, 16_000);
        assert_eq!(settings.threads(), 1);
        (settings.width, settings.height) = (1000, 625);
        assert_eq!(settings.threads(), all.min(31));
    }

    #[test]
    fn viewer_starts_with_the_same_picture() {
        // tests/viewer.test.mjs compares everything else
        let constant = format!("const START_HEADING = {START_HEADING};");
        assert!(viewer::SCRIPT.contains(&constant));
    }
}
