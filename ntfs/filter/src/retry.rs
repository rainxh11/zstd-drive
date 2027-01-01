//! One in-memory deadline per path. All times are interrupt-time ticks (100 ns).
extern crate alloc;
use alloc::vec::Vec;

const SECOND: u64 = 10_000_000;
const CAP: u64 = 3600 * SECOND;
const QUIET: u64 = 8 * SECOND / 10;
const MAX_HINTS: usize = 1024;
const MAX_RETRIES: usize = 4096;
const MAX_RETRY_UNITS: usize = 4 * 1024 * 1024; // 8 MiB of UTF-16 names

pub fn busy(rc: i32) -> bool {
    // Sharing violation, byte-range lock conflict, lock not granted, mapped file.
    matches!(rc as u32, 0xc0000043 | 0xc0000054 | 0xc0000055 | 0xc0000243)
}

pub fn gone(rc: i32) -> bool {
    matches!(rc as u32, 0xc0000034 | 0xc000003a | 0xc0000056 | 0xc0000123)
}

fn delay(attempt: u8, random: u64) -> u64 {
    // Equal jitter keeps the first half of the interval mandatory. Randomize
    // after capping so files do not synchronize on the one-hour boundary.
    let upper = (2 * SECOND << attempt.min(11)).min(CAP);
    upper / 2 + random % (upper / 2 + 1)
}

pub struct Item {
    pub path: Vec<u16>,
    due: u64,
    pub failures: u8,
}

pub struct Queue {
    items: Vec<Item>,
    retries: usize,
    retry_units: usize,
    seed: u64,
}

impl Queue {
    pub const fn new() -> Self {
        Self {
            items: Vec::new(),
            retries: 0,
            retry_units: 0,
            seed: 0,
        }
    }

    pub fn deferred(&self) -> usize {
        self.retries
    }

    fn locate(&self, path: &[u16]) -> Result<usize, usize> {
        self.items.binary_search_by(|p| p.path.as_slice().cmp(path))
    }

    fn insert(&mut self, i: usize, path: &[u16], due: u64, failures: u8) -> bool {
        let mut copy = Vec::new();
        if self.items.try_reserve(1).is_err() || copy.try_reserve_exact(path.len()).is_err() {
            return false;
        }
        copy.extend_from_slice(path);
        self.items.insert(
            i,
            Item {
                path: copy,
                due,
                failures,
            },
        );
        true
    }

    pub fn hint(&mut self, path: &[u16], now: u64) -> bool {
        let due = now.saturating_add(QUIET);
        match self.locate(path) {
            Ok(i) => {
                // Repeated notifications must neither reset exponential
                // backoff nor push a busy path's deadline out indefinitely.
                if self.items[i].failures == 0 {
                    self.items[i].due = due;
                }
                true
            }
            Err(i) => self.items.len() - self.retries < MAX_HINTS && self.insert(i, path, due, 0),
        }
    }

    pub fn defer(&mut self, path: &[u16], failures: u8, now: u64) -> bool {
        // SplitMix64, seeded once with the current interrupt clock. The
        // scheduler is serialized; simultaneous failures get different draws.
        if self.seed == 0 {
            self.seed = now;
        }
        self.seed = self.seed.wrapping_add(0x9e3779b97f4a7c15);
        let mut x = self.seed;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
        let due = now.saturating_add(delay(failures, x ^ (x >> 31)));
        let next = failures.saturating_add(1);
        let position = self.locate(path);
        if let Ok(i) = position
            && self.items[i].failures > 0
        {
            return true;
        }
        if self.retries >= MAX_RETRIES || path.len() > MAX_RETRY_UNITS - self.retry_units {
            return false;
        }
        match position {
            // A new close may have arrived while this attempt was doing I/O.
            Ok(i) => {
                self.items[i].due = due;
                self.items[i].failures = next;
            }
            Err(i) => {
                if !self.insert(i, path, due, next) {
                    return false;
                }
            }
        }
        self.retries += 1;
        self.retry_units += path.len();
        true
    }

    fn remove(&mut self, i: usize) -> Item {
        let item = self.items.remove(i);
        if item.failures != 0 {
            self.retries -= 1;
            self.retry_units -= item.path.len();
        }
        item
    }

    pub fn take(&mut self, path: &[u16]) -> Option<Item> {
        self.locate(path).ok().map(|i| self.remove(i))
    }

    pub fn ready(&mut self, now: u64) -> Option<Item> {
        let (i, _) = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, p)| p.due <= now)
            .min_by_key(|(_, p)| p.due)?;
        Some(self.remove(i))
    }

    pub fn retain(&mut self, keep: impl Fn(&[u16]) -> bool) {
        self.items.retain(|p| {
            if keep(&p.path) {
                return true;
            }
            if p.failures != 0 {
                self.retries -= 1;
                self.retry_units -= p.path.len();
            }
            false
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exponential_windows_saturate_but_keep_jitter() {
        let mut queue = Queue::new();
        let mut now = SECOND;
        let mut failures = 0;
        let mut draws = std::collections::BTreeSet::new();
        for step in 0..512 {
            let upper = (2u64 << step.min(11)).min(3600) * SECOND;
            assert_eq!(delay(failures, 0), upper / 2);
            assert_eq!(delay(failures, upper / 2), upper);
            assert!(queue.defer(&[1], failures, now));
            let due = queue.items[0].due;
            assert!((upper / 2..=upper).contains(&(due - now)));
            if step >= 11 {
                draws.insert(due - now);
            }
            assert!(queue.ready(due - 1).is_none());
            failures = queue.ready(due).unwrap().failures;
            now = due;
        }
        assert_eq!(failures, u8::MAX);
        assert!(draws.len() > 490);
    }

    #[test]
    fn close_bursts_coalesce_without_resetting_backoff() {
        let mut q = Queue::new();
        assert!(q.hint(&[2], 0));
        assert!(q.hint(&[2], SECOND / 2));
        assert!(q.ready(QUIET).is_none());
        let job = q.ready(QUIET + SECOND / 2).unwrap();
        assert_eq!(job.failures, 0);
        assert!(q.hint(&job.path, 2 * SECOND));
        assert!(q.defer(&job.path, job.failures, 2 * SECOND));
        let deadline = q.items[0].due;
        assert!(q.hint(&job.path, deadline - 1));
        assert_eq!(q.deferred(), 1);
        assert_eq!(q.ready(deadline).unwrap().failures, 1);
        assert_eq!(q.deferred(), 0);
        assert!(q.ready(u64::MAX).is_none());
    }

    #[test]
    fn independent_deadlines_and_policy_removal() {
        let mut q = Queue::new();
        assert!(q.defer(&[3], 20, SECOND));
        assert!(q.defer(&[1], 20, SECOND));
        assert_ne!(q.items[0].due, q.items[1].due);
        assert!(q.hint(&[2], SECOND));
        assert_eq!(q.ready(2 * SECOND).unwrap().path, [2]);
        q.retain(|p| p == [1]);
        assert_eq!(q.deferred(), 1);
        assert!(q.take(&[3]).is_none());
        let job = q.take(&[1]).unwrap();
        assert_eq!(job.failures, 21);
        assert_eq!(q.retry_units, 0);
        assert!(q.ready(u64::MAX).is_none());
    }

    #[test]
    fn saturation_preserves_capacity_for_fresh_notifications() {
        let mut q = Queue::new();
        for i in 0..MAX_RETRIES {
            assert!(q.defer(&[i as u16], 0, 10));
        }
        assert!(!q.defer(&[u16::MAX], 0, 10));
        assert!(q.hint(&[u16::MAX], 10));
        assert_eq!(q.ready(10 + QUIET).unwrap().path, [u16::MAX]);
        q.retain(|_| false);
        assert_eq!((q.deferred(), q.retry_units), (0, 0));
        assert!(q.defer(&[u16::MAX], 0, 20));
    }

    #[test]
    fn access_denied_and_deleted_paths_are_not_busy() {
        for rc in [0xc0000043u32, 0xc0000054, 0xc0000055, 0xc0000243] {
            assert!(busy(rc as i32));
            assert!(!gone(rc as i32));
        }
        for rc in [0xc0000034u32, 0xc000003a, 0xc0000056, 0xc0000123] {
            assert!(gone(rc as i32));
            assert!(!busy(rc as i32));
        }
        for rc in [0xc0000022u32, 0xc000003e, 0xc000009a] {
            assert!(!busy(rc as i32));
            assert!(!gone(rc as i32));
        }
    }
}
