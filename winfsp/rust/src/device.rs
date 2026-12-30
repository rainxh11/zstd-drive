//! Reference and expiration transitions from device.c and driver.h.
//! The storage owner must keep the device extension live through final release.
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub struct Lifetime {
    refs: AtomicU32,
    expiring: AtomicBool,
    retiring: AtomicBool,
}

impl Default for Lifetime {
    fn default() -> Self {
        Self {
            refs: AtomicU32::new(1),
            expiring: AtomicBool::new(false),
            retiring: AtomicBool::new(false),
        }
    }
}

/// A single reference. Dropping a final reference requests deletion at a
/// suitable IRQL. The storage owner calls take_delete exactly once per deletion.
#[must_use]
pub struct Reference<'a>(&'a Lifetime);

impl Drop for Reference<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[must_use]
pub struct Expiration<'a>(Reference<'a>);
impl Drop for Expiration<'_> {
    fn drop(&mut self) {
        // End single-flight before dropping the reference that protects this field.
        self.0.0.expiring.store(false, Ordering::Release);
    }
}

impl Lifetime {
    pub fn reference(&self) -> Option<Reference<'_>> {
        self.refs
            .try_update(Ordering::Acquire, Ordering::Relaxed, |n| {
                if n == 0 { None } else { n.checked_add(1) }
            })
            .ok()
            .map(|_| Reference(self))
    }

    fn release(&self) {
        if self.refs.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.retiring.store(true, Ordering::Release);
        }
    }

    pub fn begin_expiration(&self) -> Option<Expiration<'_>> {
        let reference = self.reference()?;
        if self
            .expiring
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return None;
        }
        Some(Expiration(reference))
    }

    pub fn take_delete(&self) -> bool {
        self.retiring.swap(false, Ordering::AcqRel)
    }
}

/// The initial device reference cannot be released twice.
pub struct Owner<'a>(&'a Lifetime);
impl<'a> Owner<'a> {
    pub fn init(lifetime: &'a mut Lifetime) -> Self {
        *lifetime = Lifetime::default();
        Self(lifetime)
    }
    pub fn lifetime(&self) -> &'a Lifetime {
        self.0
    }
}
impl Drop for Owner<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Expiry(pub u64);
impl Expiry {
    pub fn from_ms(now: u64, ms: u32) -> Self {
        Self::from_ticks(
            now,
            if ms == u32::MAX {
                u64::MAX
            } else {
                ms as u64 * 10_000
            },
        )
    }
    pub fn from_ticks(now: u64, timeout: u64) -> Self {
        Self(match timeout {
            0 | u64::MAX => timeout,
            _ => now.wrapping_add(timeout),
        })
    }
    pub fn valid(self, now: u64) -> bool {
        self.0 == u64::MAX || self.0 > now
    }
    pub fn valid_for_sweep(self, cutoff: u64) -> bool {
        self.0 > cutoff
    }
}
