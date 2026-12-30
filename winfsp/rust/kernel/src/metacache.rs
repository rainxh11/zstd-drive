//! Bounded, nonpaged cache of validated response records. A reader takes
//! sole ownership with an atomic swap, so eviction never races the copy.
//! Under contention a miss simply uses the normal filesystem transaction.
use crate::wdk::*;
use core::{
    ptr,
    sync::atomic::{AtomicPtr, AtomicU64, Ordering},
};
use winfsp_driver::wire::Reply;
use winfsp_driver::{ops, volume::Params};

const TAG: u32 = u32::from_le_bytes(*b"FspM");
const COUNT: usize = 32;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Key {
    pub file: usize,
    pub kind: u32,
    pub mask: u32,
}
impl Key {
    fn index(self) -> usize {
        ((self.file >> 4) ^ (self.file >> 12) ^ self.kind as usize ^ self.mask as usize) % COUNT
    }
    fn timeout(self, p: &Params) -> u32 {
        let offset = match self.kind {
            ops::QUERY_VOLUME => 460,
            ops::QUERY_SECURITY => 468,
            ops::QUERY_STREAM => 472,
            ops::QUERY_EA => 476,
            _ => return 0,
        };
        let b = p.bytes();
        u32::from_le_bytes([b[offset], b[offset + 1], b[offset + 2], b[offset + 3]])
    }
}
struct Record {
    key: Key,
    epoch: u64,
    expires: u64,
    len: usize,
}
pub struct Cache {
    generation: AtomicU64,
    slots: [AtomicPtr<Record>; COUNT],
}
impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}
impl Cache {
    pub const fn new() -> Self {
        Self {
            generation: AtomicU64::new(1),
            slots: [const { AtomicPtr::new(ptr::null_mut()) }; COUNT],
        }
    }
    pub fn epoch(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    pub fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
    pub fn clear(&self) {
        self.invalidate();
        for slot in &self.slots {
            let p = slot.swap(ptr::null_mut(), Ordering::AcqRel);
            if !p.is_null() {
                drop(Owned(p));
            }
        }
    }
    pub(crate) fn lookup<T>(&self, key: Key, copy: impl FnOnce(&Reply<'_>) -> T) -> Option<T> {
        let slot = &self.slots[key.index()];
        let p = slot.swap(ptr::null_mut(), Ordering::AcqRel);
        if p.is_null() {
            return None;
        }
        let record = Owned(p);
        // SAFETY: the swap transferred sole ownership of an initialized
        // record and its trailing zero-padded wire frame to this thread.
        unsafe {
            let r = &*p;
            let mut tick = 0;
            if r.epoch != self.epoch() || KeQueryInterruptTimePrecise(&mut tick) >= r.expires {
                return None;
            }
            let value = if r.key == key {
                let bytes = core::slice::from_raw_parts(p.add(1).cast(), r.len);
                Some(copy(&Reply::consume(bytes).ok()?.0))
            } else {
                None
            };
            if slot
                .compare_exchange(ptr::null_mut(), p, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                core::mem::forget(record);
            }
            value
        }
    }
    pub(crate) fn remember(&self, key: Key, epoch: u64, p: &Params, reply: &Reply<'_>) {
        let timeout = key.timeout(p);
        if timeout == 0 || epoch != self.epoch() || reply.kind != key.kind || reply.status.0 != 0 {
            return;
        }
        let bytes = reply.frame();
        let len = bytes.len().next_multiple_of(8);
        // SAFETY: response is privately copied, bounded by RESPONSE_MAX.
        // Zero-filled nonpaged storage includes padding through aligned end.
        unsafe {
            let data =
                ExAllocatePool2(0x40, (size_of::<Record>() + len) as u64, TAG).cast::<Record>();
            if data.is_null() {
                return;
            }
            let mut tick = 0;
            let expires = if timeout == u32::MAX {
                u64::MAX
            } else {
                KeQueryInterruptTimePrecise(&mut tick).saturating_add(u64::from(timeout) * 10_000)
            };
            data.write(Record {
                key,
                epoch,
                expires,
                len,
            });
            ptr::copy_nonoverlapping(bytes.as_ptr(), data.add(1).cast(), bytes.len());
            let old = self.slots[key.index()].swap(data, Ordering::AcqRel);
            if !old.is_null() {
                drop(Owned(old));
            }
        }
    }
}
struct Owned(*mut Record);
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: only successful removal from a slot constructs this guard.
        unsafe {
            ExFreePoolWithTag(self.0.cast(), TAG);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn map_and_epoch() {
        let c = Cache::new();
        let before = c.epoch();
        c.invalidate();
        assert_ne!(before, c.epoch());
        let k = Key {
            file: usize::MAX,
            kind: ops::QUERY_SECURITY,
            mask: 7,
        };
        assert!(k.index() < COUNT);
        assert_ne!(k.index(), Key { mask: 3, ..k }.index());
        let mut bytes = [0u16; 504];
        bytes[0] = 0xf000 | 248;
        bytes[1] = 0xf001;
        for x in &mut bytes[2..] {
            *x = 0xf000;
        }
        let p = Params::decode(&bytes, false).unwrap();
        assert_eq!(k.timeout(&p), 0);
    }
}
