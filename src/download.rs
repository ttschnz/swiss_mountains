//! Downloads from swisstopo, and access to the local copies.

use std::fs;
use std::io::ErrorKind;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use log::{debug, info, warn};

use crate::progress::Progress;

const BASE_URL: &str = "https://data.geo.admin.ch";
/// Give up on a file after this many attempts.
const ATTEMPTS: u32 = 5;
/// The files are about 1 MB. This only protects from running out of memory.
const MAX_SIZE: u64 = 50_000_000;

pub struct Downloader {
    agent: ureq::Agent,
    base_url: String,
    threads: usize,
    retry_delay: Duration,
}

/// Whether it makes sense to try again.
pub enum Failure {
    Temporary(anyhow::Error),
    Permanent(anyhow::Error),
}

impl Failure {
    /// The content is not what it should be, e.g. because it is incomplete.
    pub fn invalid(error: anyhow::Error) -> Self {
        Failure::Temporary(error.context("received an invalid file"))
    }
}

impl Downloader {
    /// Downloads up to `threads` files at the same time.
    pub fn new(threads: usize) -> Self {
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
            base_url: BASE_URL.to_string(),
            threads,
            retry_delay: Duration::from_millis(500),
        }
    }

    /// Calls `download` for all items, several at the same time. It has to return the
    /// number of bytes.
    ///
    /// Failures are reported as a warning, so everything else can still be processed.
    pub fn run<T: Sync>(
        &self,
        label: &'static str,
        items: &[T],
        download: impl Fn(&T) -> Result<usize> + Sync,
    ) {
        let start = Instant::now();
        let progress = Progress::new(label, items.len());
        let next = AtomicUsize::new(0);
        let bytes = AtomicUsize::new(0);
        let failures = AtomicUsize::new(0);
        let failures_in_a_row = AtomicUsize::new(0);
        // if nothing works anymore, there is no point in trying the remaining ones
        let is_hopeless = || failures_in_a_row.load(Ordering::Relaxed) >= 2 * self.threads.max(5);
        thread::scope(|scope| {
            for _ in 0..self.threads.min(items.len()) {
                scope.spawn(|| {
                    while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if is_hopeless() {
                            break;
                        }
                        match download(item) {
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

    /// Calls `attempt` with the url of a file, and again if that failed temporarily.
    pub fn retry<T>(&self, path: &str, attempt: impl Fn(&str) -> Result<T, Failure>) -> Result<T> {
        let url = format!("{}/{path}", self.base_url);
        let mut delay = self.retry_delay;
        let mut number = 1;
        loop {
            match attempt(&url) {
                Ok(result) => return Ok(result),
                Err(Failure::Temporary(error)) if number < ATTEMPTS => {
                    debug!("attempt {number} to download {url} failed: {error:#}");
                    thread::sleep(delay);
                    delay *= 2;
                    number += 1;
                }
                Err(Failure::Temporary(error) | Failure::Permanent(error)) => {
                    return Err(error.context(format!("could not download {url}")));
                }
            }
        }
    }

    /// Returns the file or a part of it. Servers are allowed to ignore the range, and to
    /// send everything instead.
    pub fn request(&self, url: &str, range: Option<Range<u64>>) -> Result<Vec<u8>, Failure> {
        let mut request = self.agent.get(url);
        if let Some(Range { start, end }) = range {
            request = request.header("Range", format!("bytes={start}-{}", end - 1));
        }
        let mut response = request.call().map_err(|error| match error {
            ureq::Error::StatusCode(status @ (400 | 401 | 403 | 404 | 410)) => {
                Failure::Permanent(anyhow!("the server responded with status {status}"))
            }
            error => Failure::Temporary(error.into()),
        })?;
        let body = response.body_mut();
        if body.content_length().is_some_and(|size| size > MAX_SIZE) {
            return Err(Failure::Permanent(anyhow!("the file is too large")));
        }
        body.with_config()
            .limit(MAX_SIZE)
            .read_to_vec()
            .map_err(|error| Failure::Temporary(error.into()))
    }
}

/// Decodes the local copy of something that was downloaded before.
pub fn load<T>(path: &Path, decode: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            bail!("{} was not downloaded", path.display())
        }
        Err(error) => return Err(error).with_context(|| format!("could not read {path:?}")),
    };
    decode(&bytes).map_err(|error| {
        // files are checked before they are stored, so the disk must be at fault
        let _ = fs::remove_file(path);
        error.context(format!("{path:?} was damaged and got removed, try again"))
    })
}

/// A server with prepared responses for tests.
#[cfg(test)]
pub mod mock {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    pub fn response(status: &str, body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend(body);
        response
    }

    /// Serves the given responses one after the other, then closes. Returns a downloader
    /// for this server and the headers of all requests.
    pub fn serve(responses: Vec<Vec<u8>>) -> (Downloader, Arc<Mutex<Vec<String>>>) {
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
        (downloader(&address), requests)
    }

    /// Downloads one file after the other from the given address.
    pub fn downloader(address: &str) -> Downloader {
        Downloader {
            base_url: address.to_string(),
            retry_delay: Duration::from_millis(1),
            ..Downloader::new(1)
        }
    }
}
