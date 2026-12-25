//! Download and local storage of tiles.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use log::{debug, info, warn};

use super::{decode, Dataset, Detail, Tile};
use crate::files::write_atomically;
use crate::progress::Progress;

const BASE_URL: &str = "https://data.geo.admin.ch";
/// Give up on a tile after this many attempts.
const ATTEMPTS: u32 = 5;
/// The files are about 1 MB. This only protects from running out of memory.
const MAX_FILE_SIZE: u64 = 50_000_000;

/// A tile in a certain resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileRequest {
    pub dataset: Dataset,
    pub tile: Tile,
    pub detail: Detail,
}

/// Local copy of the tiles, which downloads missing ones.
///
/// Every tile is a separate file with the content as it was downloaded. Any number of
/// processes can use the same directory at the same time.
pub struct TileStore {
    directory: PathBuf,
    /// `None` if only the local copy should be used.
    downloader: Option<Downloader>,
}

struct Downloader {
    agent: ureq::Agent,
    base_url: String,
    threads: usize,
    retry_delay: Duration,
}

/// Whether it makes sense to try again.
enum Failure {
    Temporary(anyhow::Error),
    Permanent(anyhow::Error),
}

impl TileStore {
    /// A store that downloads up to `threads` files at the same time.
    pub fn new(directory: impl Into<PathBuf>, threads: usize) -> Self {
        Self {
            directory: directory.into(),
            downloader: Some(Downloader::new(BASE_URL, threads)),
        }
    }

    /// A store that only contains what was downloaded before.
    pub fn offline(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            downloader: None,
        }
    }

    /// Downloads all of the given tiles that are not available locally. Tiles without
    /// any data are ignored.
    ///
    /// Tiles which could not be downloaded are reported as a warning here and as an
    /// error when trying to use them, so everything else can still be processed.
    pub fn fetch(&self, requests: impl IntoIterator<Item = TileRequest>) {
        let Some(downloader) = &self.downloader else {
            return;
        };
        let mut missing: Vec<TileRequest> = requests
            .into_iter()
            .filter(|request| request.dataset.covers(request.tile))
            .collect();
        missing.sort_unstable();
        missing.dedup();
        let requested = missing.len();
        missing.retain(|request| self.find(request).is_none());
        if missing.is_empty() {
            debug!("all {requested} tiles are available locally");
            return;
        }

        let start = Instant::now();
        info!("downloading {} of {requested} tiles", missing.len());
        let progress = Progress::new("downloading tiles", missing.len());
        let next = AtomicUsize::new(0);
        let bytes = AtomicU64::new(0);
        let failures = AtomicUsize::new(0);
        let failures_in_a_row = AtomicUsize::new(0);
        // if nothing works anymore, there is no point in trying the remaining ones
        let is_hopeless =
            || failures_in_a_row.load(Ordering::Relaxed) >= 2 * downloader.threads.max(5);
        thread::scope(|scope| {
            for _ in 0..downloader.threads.min(missing.len()) {
                scope.spawn(|| {
                    while let Some(request) = missing.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if is_hopeless() {
                            break;
                        }
                        match self.download(downloader, request) {
                            Ok(size) => {
                                bytes.fetch_add(size, Ordering::Relaxed);
                                failures_in_a_row.store(0, Ordering::Relaxed);
                            }
                            Err(error) => {
                                warn!("{error:#}");
                                failures.fetch_add(1, Ordering::Relaxed);
                                failures_in_a_row.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        progress.step();
                    }
                });
            }
        });

        if is_hopeless() {
            warn!("too many downloads failed in a row, skipping the remaining ones");
        }
        let (megabytes, seconds) = (
            bytes.into_inner() as f64 / 1e6,
            start.elapsed().as_secs_f64(),
        );
        info!(
            "downloaded {megabytes:.1} MB in {seconds:.1} s ({:.0} Mbit/s), {} failures",
            megabytes * 8.0 / seconds,
            failures.into_inner()
        );
    }

    /// Heights in metres, row by row from north to south. Pixels without data are NaN.
    /// `None` if there is nothing for this tile at all.
    pub fn heights(&self, tile: Tile, detail: Detail) -> Result<Option<Vec<f32>>> {
        self.load(Dataset::SwissAlti3d, tile, detail, decode::heights)
    }

    /// Interleaved RGB values, row by row from north to south. `None` if there is
    /// nothing for this tile.
    pub fn image(&self, tile: Tile, detail: Detail) -> Result<Option<Vec<u8>>> {
        self.load(Dataset::SwissImage, tile, detail, decode::image)
    }

    fn load<T>(
        &self,
        dataset: Dataset,
        tile: Tile,
        detail: Detail,
        decode: fn(&[u8], Detail) -> Result<T>,
    ) -> Result<Option<T>> {
        if !dataset.covers(tile) {
            return Ok(None);
        }
        let request = TileRequest {
            dataset,
            tile,
            detail,
        };
        let Some(path) = self.find(&request) else {
            if self.downloader.is_none() {
                debug!("{request:?} is not available offline");
                return Ok(None);
            }
            bail!("{} was not downloaded", dataset.item(tile).unwrap());
        };
        let bytes = fs::read(&path).with_context(|| format!("could not read {path:?}"))?;
        match decode(&bytes, detail) {
            Ok(data) => Ok(Some(data)),
            Err(error) => {
                // files are checked before they are stored, so the disk must be at fault
                let _ = fs::remove_file(&path);
                Err(error.context(format!("{path:?} was damaged and got removed, try again")))
            }
        }
    }

    /// The local file which contains the requested tile.
    fn find(&self, request: &TileRequest) -> Option<PathBuf> {
        let candidates: &[Detail] = match request.detail {
            // full files contain the overview too
            Detail::Overview => &[Detail::Overview, Detail::Full],
            Detail::Full => &[Detail::Full],
        };
        candidates
            .iter()
            .filter_map(|detail| self.path(request.dataset, request.tile, *detail))
            .find(|path| path.is_file())
    }

    fn path(&self, dataset: Dataset, tile: Tile, content: Detail) -> Option<PathBuf> {
        let name = format!("{}_{}m.tif", dataset.item(tile)?, content.pixel_size());
        Some(self.directory.join(dataset.info().name).join(name))
    }

    /// Downloads a tile and returns the number of bytes.
    fn download(&self, downloader: &Downloader, request: &TileRequest) -> Result<u64> {
        let TileRequest {
            dataset,
            tile,
            detail,
        } = *request;
        let (bytes, content) = downloader.get(dataset, tile, detail)?;
        let path = self.path(dataset, tile, content).context("no such tile")?;
        write_atomically(&path, &bytes)?;
        Ok(bytes.len() as u64)
    }
}

impl Downloader {
    fn new(base_url: &str, threads: usize) -> Self {
        let threads = threads.max(1);
        let agent = ureq::Agent::config_builder()
            .user_agent(concat!(
                env!("CARGO_PKG_NAME"),
                "/",
                env!("CARGO_PKG_VERSION")
            ))
            .timeout_connect(Some(Duration::from_secs(15)))
            // Some requests stall for more than a minute. Asking again is faster.
            .timeout_per_read(Some(Duration::from_secs(15)))
            .max_idle_connections(threads)
            .max_idle_connections_per_host(threads)
            .build()
            .new_agent();
        Self {
            agent,
            base_url: base_url.to_string(),
            threads,
            retry_delay: Duration::from_millis(500),
        }
    }

    /// Returns the (partial) file and tells which part it is.
    fn get(&self, dataset: Dataset, tile: Tile, detail: Detail) -> Result<(Vec<u8>, Detail)> {
        let item = dataset.item(tile).context("no such tile")?;
        let info = dataset.info();
        let url = format!(
            "{}/{}/{item}/{item}{}",
            self.base_url, info.collection, info.file_suffix
        );
        let mut delay = self.retry_delay;
        let mut attempt = 1;
        loop {
            match self.try_get(&url, dataset, detail) {
                Ok(result) => return Ok(result),
                Err(Failure::Temporary(error)) if attempt < ATTEMPTS => {
                    debug!("attempt {attempt} to download {url} failed: {error:#}");
                    thread::sleep(delay);
                    delay *= 2;
                    attempt += 1;
                }
                Err(Failure::Temporary(error) | Failure::Permanent(error)) => {
                    return Err(error.context(format!("could not download {url}")));
                }
            }
        }
    }

    fn try_get(
        &self,
        url: &str,
        dataset: Dataset,
        detail: Detail,
    ) -> Result<(Vec<u8>, Detail), Failure> {
        if detail == Detail::Overview {
            let limit = dataset.info().overview_bytes;
            let (is_partial, bytes) = self.request(url, Some(limit))?;
            if dataset.check(&bytes, Detail::Overview).is_ok() {
                // servers are allowed to ignore the range and to send everything
                let content = if is_partial {
                    Detail::Overview
                } else {
                    Detail::Full
                };
                return Ok((bytes, content));
            }
            debug!("the first {limit} bytes of {url} are not enough, trying the whole file");
        }
        let (_, bytes) = self.request(url, None)?;
        dataset
            .check(&bytes, Detail::Full)
            .map_err(|error| Failure::Temporary(error.context("received an invalid file")))?;
        Ok((bytes, Detail::Full))
    }

    /// Returns whether the response is only a part of the file, and the content.
    fn request(&self, url: &str, limit: Option<usize>) -> Result<(bool, Vec<u8>), Failure> {
        let mut request = self.agent.get(url);
        if let Some(limit) = limit {
            request = request.header("Range", format!("bytes=0-{}", limit - 1));
        }
        let mut response = request.call().map_err(|error| match error {
            ureq::Error::StatusCode(status @ (400 | 401 | 403 | 404 | 410)) => {
                Failure::Permanent(anyhow!("the server responded with status {status}"))
            }
            error => Failure::Temporary(error.into()),
        })?;
        let is_partial = response.status() == 206;
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_FILE_SIZE)
            .read_to_vec()
            .map_err(|error| Failure::Temporary(error.into()))?;
        Ok((is_partial, bytes))
    }
}

/// Tiles with made up content for tests.
#[cfg(test)]
pub mod synthetic {
    use super::*;
    use std::io::Cursor;
    use tiff::encoder::{colortype, TiffEncoder};

    /// Creates a store with the given tiles. Heights and colors are given as a function
    /// of the LV95 coordinates in metres.
    pub fn store(
        directory: &std::path::Path,
        tiles: impl IntoIterator<Item = Tile>,
        height: impl Fn(f64, f64) -> f32,
        color: impl Fn(f64, f64) -> [u8; 3],
    ) -> TileStore {
        let store = TileStore::offline(directory);
        for tile in tiles {
            let save = |dataset, content: Vec<u8>| {
                let path = store
                    .path(dataset, tile, Detail::Full)
                    .expect("no such tile");
                write_atomically(&path, &content).unwrap();
            };
            save(Dataset::SwissAlti3d, file(tile, |e, n| vec![height(e, n)]));
            save(
                Dataset::SwissImage,
                image_file(tile, |e, n| color(e, n).to_vec()),
            );
        }
        store
    }

    /// The value of all pixels of a tile.
    fn pixels<T>(tile: Tile, width: u32, value: impl Fn(f64, f64) -> Vec<T>) -> Vec<T> {
        let metres = |index: u32| (f64::from(index) + 0.5) * 1000.0 / f64::from(width);
        let (west, north) = (f64::from(tile.e) * 1000.0, f64::from(tile.n + 1) * 1000.0);
        (0..width * width)
            .flat_map(|i| value(west + metres(i % width), north - metres(i / width)))
            .collect()
    }

    /// A file with the same structure as the real ones: one image at 2 m and one at 4 m.
    pub fn file(tile: Tile, value: impl Fn(f64, f64) -> Vec<f32>) -> Vec<u8> {
        let mut file = Cursor::new(vec![]);
        let mut encoder = TiffEncoder::new(&mut file).unwrap();
        for width in [500, 250] {
            encoder
                .write_image::<colortype::Gray32Float>(width, width, &pixels(tile, width, &value))
                .unwrap();
        }
        file.into_inner()
    }

    fn image_file(tile: Tile, value: impl Fn(f64, f64) -> Vec<u8>) -> Vec<u8> {
        let mut file = Cursor::new(vec![]);
        let mut encoder = TiffEncoder::new(&mut file).unwrap();
        for width in [500, 250] {
            encoder
                .write_image::<colortype::RGB8>(width, width, &pixels(tile, width, &value))
                .unwrap();
        }
        file.into_inner()
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    const TILE: Tile = Tile { e: 2603, n: 1259 };
    /// The first part of the file, which contains the overview.
    const PREFIX: &[u8] = include_bytes!("../../tests/data/swissalti3d_2019_2603-1259_4m.tif");

    /// A whole file, which contains the same height everywhere.
    fn full_file() -> Vec<u8> {
        synthetic::file(TILE, |_, _| vec![1234.0])
    }

    fn response(status: &str, body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend(body);
        response
    }

    /// Serves the given responses one after the other, then closes. Returns the
    /// address and the headers of all requests.
    fn serve(responses: Vec<Vec<u8>>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(vec![]));
        let log = requests.clone();
        thread::spawn(move || {
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let request: Vec<String> = BufReader::new(&stream)
                    .lines()
                    .map(|line| line.unwrap())
                    .take_while(|line| !line.is_empty())
                    .collect();
                log.lock().unwrap().push(request.join("\n"));
                stream.write_all(&response).unwrap();
                // wait until the client got everything
                stream.shutdown(std::net::Shutdown::Write).unwrap();
                let _ = stream.read(&mut [0]);
            }
        });
        (address, requests)
    }

    fn store(directory: &tempfile::TempDir, address: &str) -> TileStore {
        TileStore {
            directory: directory.path().to_owned(),
            downloader: Some(Downloader {
                retry_delay: Duration::from_millis(1),
                ..Downloader::new(address, 1)
            }),
        }
    }

    fn request(detail: Detail) -> TileRequest {
        TileRequest {
            dataset: Dataset::SwissAlti3d,
            tile: TILE,
            detail,
        }
    }

    #[test]
    fn downloads_only_what_is_needed_and_only_once() {
        let directory = tempfile::tempdir().unwrap();
        let (address, requests) = serve(vec![response("206 Partial Content", PREFIX)]);
        let store = store(&directory, &address);
        for _ in 0..3 {
            store.fetch([request(Detail::Overview), request(Detail::Overview)]);
        }
        let heights = store.heights(TILE, Detail::Overview).unwrap().unwrap();
        assert_eq!(heights[153 * 250 + 249], 480.7025);

        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].starts_with(
            "GET /ch.swisstopo.swissalti3d/swissalti3d_2019_2603-1259/\
             swissalti3d_2019_2603-1259_2_2056_5728.tif "
        ));
        assert!(requests[0].to_lowercase().contains("range: bytes=0-278527"));
        // the full resolution was not requested
        assert!(store.heights(TILE, Detail::Full).is_err());
    }

    #[test]
    fn tries_again_after_temporary_errors() {
        let directory = tempfile::tempdir().unwrap();
        let mut truncated = response("200 OK", &full_file());
        truncated.truncate(1000);
        let (address, requests) = serve(vec![
            response("503 Service Unavailable", b"busy"),
            truncated,
            response("200 OK", b"<html>login to this wifi</html>"),
            response("200 OK", &full_file()),
        ]);
        let store = store(&directory, &address);
        store.fetch([request(Detail::Full)]);
        assert_eq!(requests.lock().unwrap().len(), 4);
        let heights = store.heights(TILE, Detail::Full).unwrap().unwrap();
        assert_eq!(heights, vec![1234.0; 500 * 500]);
        // the full file contains the overview as well
        let heights = store.heights(TILE, Detail::Overview).unwrap().unwrap();
        assert_eq!(heights, vec![1234.0; 250 * 250]);
    }

    #[test]
    fn gets_the_whole_file_if_the_first_part_is_not_enough() {
        let directory = tempfile::tempdir().unwrap();
        let (address, requests) = serve(vec![
            response("206 Partial Content", &PREFIX[..20_000]),
            response("200 OK", &full_file()),
        ]);
        let store = store(&directory, &address);
        store.fetch([request(Detail::Overview)]);
        assert_eq!(requests.lock().unwrap().len(), 2);
        assert!(store.heights(TILE, Detail::Overview).unwrap().is_some());
        assert!(store.heights(TILE, Detail::Full).unwrap().is_some());
    }

    #[test]
    fn does_not_insist_on_missing_files() {
        let directory = tempfile::tempdir().unwrap();
        let (address, requests) = serve(vec![
            response("404 Not Found", b""),
            response("206 Partial Content", PREFIX),
        ]);
        let store = store(&directory, &address);
        store.fetch([request(Detail::Overview)]);
        assert_eq!(requests.lock().unwrap().len(), 1);
        let error = store.heights(TILE, Detail::Overview).unwrap_err();
        assert!(error.to_string().contains("was not downloaded"));
    }

    #[test]
    fn stops_if_there_is_no_connection() {
        let directory = tempfile::tempdir().unwrap();
        // nothing listens there
        let store = store(&directory, "http://127.0.0.1:1");
        let start = Instant::now();
        store.fetch((0..200).map(|i| TileRequest {
            tile: Tile {
                e: 2600 + i % 20,
                n: 1200 + i / 20,
            },
            ..request(Detail::Overview)
        }));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn offline_store_uses_what_is_there() {
        let directory = tempfile::tempdir().unwrap();
        let store = TileStore::offline(directory.path());
        store.fetch([request(Detail::Overview)]);
        assert!(store.heights(TILE, Detail::Overview).unwrap().is_none());

        let path = store.path(Dataset::SwissAlti3d, TILE, Detail::Overview);
        write_atomically(&path.unwrap(), PREFIX).unwrap();
        assert!(store.heights(TILE, Detail::Overview).unwrap().is_some());
        assert!(store.heights(TILE, Detail::Full).unwrap().is_none());
    }

    #[test]
    fn damaged_files_are_removed() {
        let directory = tempfile::tempdir().unwrap();
        let store = TileStore::offline(directory.path());
        let path = store
            .path(Dataset::SwissAlti3d, TILE, Detail::Overview)
            .unwrap();
        write_atomically(&path, &PREFIX[..10_000]).unwrap();
        assert!(store.heights(TILE, Detail::Overview).is_err());
        assert!(!path.exists());
        assert!(store.heights(TILE, Detail::Overview).unwrap().is_none());
    }

    #[test]
    fn there_is_no_data_abroad() {
        let store = TileStore::offline("does/not/exist");
        let tile = Tile { e: 2000, n: 1000 };
        assert!(store.heights(tile, Detail::Overview).unwrap().is_none());
        assert!(store.image(tile, Detail::Overview).unwrap().is_none());
    }
}
