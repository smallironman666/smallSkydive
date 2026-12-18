//! Change-gated frame stream: a background thread captures the screen at a
//! fixed interval, keeps only frames whose content hash changed, and wakes
//! waiters. Frames stay in memory (never written to disk).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::macos;

#[derive(Default)]
struct State {
    seq: u64,
    hash: u64,
    last_png: Vec<u8>,
    samples: u64,
    changes: u64,
}

pub struct FrameStream {
    state: Arc<(Mutex<State>, Condvar)>,
    running: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    interval_ms: u64,
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

impl FrameStream {
    pub fn start(interval_ms: u64) -> Self {
        let interval = interval_ms.clamp(100, 2000);
        let state = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let running = Arc::new(AtomicBool::new(true));
        let s = Arc::clone(&state);
        let r = Arc::clone(&running);
        let handle = std::thread::spawn(move || {
            while r.load(Ordering::Relaxed) {
                if let Ok(png) = macos::capture_screen_jpg() {
                    let hash = fnv1a(&png);
                    let (lock, cv) = &*s;
                    if let Ok(mut st) = lock.lock() {
                        st.samples += 1;
                        if st.seq == 0 || st.hash != hash {
                            st.seq += 1;
                            st.hash = hash;
                            st.last_png = png;
                            st.changes += 1;
                            cv.notify_all();
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(interval));
            }
        });
        Self {
            state,
            running,
            handle: Some(handle),
            interval_ms: interval,
        }
    }

    pub fn interval_ms(&self) -> u64 {
        self.interval_ms
    }

    /// (seq, samples, changes)
    pub fn snapshot(&self) -> (u64, u64, u64) {
        let (lock, _) = &*self.state;
        match lock.lock() {
            Ok(st) => (st.seq, st.samples, st.changes),
            Err(_) => (0, 0, 0),
        }
    }

    /// Wait until the sequence number moves past `since_seq`.
    pub fn wait_change(&self, since_seq: u64, timeout: Duration) -> Option<u64> {
        let (lock, cv) = &*self.state;
        let deadline = Instant::now() + timeout;
        let mut st = lock.lock().ok()?;
        loop {
            if st.seq > since_seq {
                return Some(st.seq);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (next, res) = cv.wait_timeout(st, deadline - now).ok()?;
            st = next;
            if res.timed_out() {
                return if st.seq > since_seq {
                    Some(st.seq)
                } else {
                    None
                };
            }
        }
    }

    pub fn latest(&self) -> Option<Vec<u8>> {
        let (lock, _) = &*self.state;
        let st = lock.lock().ok()?;
        if st.last_png.is_empty() {
            None
        } else {
            Some(st.last_png.clone())
        }
    }
}

impl Drop for FrameStream {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
