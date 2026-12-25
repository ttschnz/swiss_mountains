//! Progress messages for long running steps.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use log::info;

const INTERVAL: Duration = Duration::from_secs(5);

/// Counts finished items from any number of threads and logs the progress every few
/// seconds.
pub struct Progress {
    label: &'static str,
    total: usize,
    done: AtomicUsize,
    start: Instant,
    last_message: Mutex<Instant>,
}

impl Progress {
    pub fn new(label: &'static str, total: usize) -> Self {
        Self {
            label,
            total,
            done: AtomicUsize::new(0),
            start: Instant::now(),
            last_message: Mutex::new(Instant::now()),
        }
    }

    /// Marks one item as finished.
    pub fn step(&self) {
        let done = self.done.fetch_add(1, Ordering::Relaxed) + 1;
        // if another thread is just writing a message, there is no need for a second one
        let Ok(mut last_message) = self.last_message.try_lock() else {
            return;
        };
        if last_message.elapsed() >= INTERVAL && done < self.total {
            *last_message = Instant::now();
            let remaining =
                self.start.elapsed().as_secs_f64() * (self.total - done) as f64 / done as f64;
            info!(
                "{}: {done}/{} (about {remaining:.0} s left)",
                self.label, self.total
            );
        }
    }
}
