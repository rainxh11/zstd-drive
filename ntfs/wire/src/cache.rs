//! Allocation-free directory for the minifilter's 64 KiB pages. The driver
//! owns the page buffers and serializes access. Links are one-based (0 = nil).
use crate::{APPEND, BLOCK, CacheStats, WRITE};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct FileKey {
    pub instance: usize,
    pub inode: u64,
    pub id: [u8; 32],
}
#[derive(Default)]
pub struct Slot {
    // The bucket head belongs to this array position even if the slot is free.
    head: u32,
    chain: u32,
    prev: u32,
    next: u32,
    pub file: FileKey,
    pub block: u64,
    pub len: usize,
    pub page: *mut u8,
}
#[derive(Default)]
pub struct Directory {
    newest: u32,
    oldest: u32,
    free: u32,
    used: u32,
}
#[derive(Default)]
pub struct Fence {
    serial: u64,
    writers: usize,
}
impl Fence {
    pub const fn new() -> Self {
        Self {
            serial: 0,
            writers: 0,
        }
    }
    pub fn snapshot(&self) -> u64 {
        self.serial
    }
    pub fn reset(&mut self) {
        self.serial = self.serial.wrapping_add(1);
    }
    pub fn begin(&mut self) {
        self.writers += 1;
        self.reset();
    }
    pub fn end(&mut self) {
        self.writers -= 1;
        self.reset();
    }
    pub fn may_fill(&self, token: u64) -> bool {
        self.serial == token && self.writers == 0
    }
}
fn at(link: u32) -> usize {
    link as usize - 1
}
fn bucket(file: &FileKey, block: u64, len: usize) -> usize {
    let mut h = block ^ file.inode.rotate_left(17);
    for &byte in &file.id[..8] {
        h = h.wrapping_mul(0x100000001b3) ^ byte as u64;
    }
    (h % len as u64) as usize
}
impl Directory {
    pub const fn empty() -> Self {
        Self {
            oldest: 0,
            newest: 0,
            used: 0,
            free: 0,
        }
    }
    pub fn find(&self, slots: &[Slot], file: &FileKey, block: u64) -> Option<usize> {
        if slots.is_empty() {
            return None;
        }
        let mut link = slots[bucket(file, block, slots.len())].head;
        while link != 0 {
            let s = &slots[at(link)];
            if s.block == block && s.file == *file {
                return Some(at(link));
            }
            link = s.chain;
        }
        None
    }
    fn unlink(&mut self, slots: &mut [Slot], i: usize) {
        let (p, n) = (slots[i].prev, slots[i].next);
        if p != 0 {
            slots[at(p)].next = n
        } else {
            self.oldest = n
        }
        if n != 0 {
            slots[at(n)].prev = p
        } else {
            self.newest = p
        }
    }
    fn push(&mut self, slots: &mut [Slot], i: usize) {
        let link = i as u32 + 1;
        slots[i].prev = self.newest;
        slots[i].next = 0;
        if self.newest != 0 {
            slots[at(self.newest)].next = link
        } else {
            self.oldest = link
        }
        self.newest = link;
    }
    pub fn touch(&mut self, slots: &mut [Slot], i: usize) {
        if self.newest != i as u32 + 1 {
            self.unlink(slots, i);
            self.push(slots, i);
        }
    }
    fn remove(&mut self, slots: &mut [Slot], i: usize) {
        self.unlink(slots, i);
        let b = bucket(&slots[i].file, slots[i].block, slots.len());
        let mut link = slots[b].head;
        let mut prior = 0;
        while link != 0 && at(link) != i {
            prior = link;
            link = slots[at(link)].chain
        }
        if prior == 0 {
            slots[b].head = slots[i].chain
        } else {
            slots[at(prior)].chain = slots[i].chain
        }
        slots[i].len = 0;
        slots[i].chain = self.free;
        self.free = i as u32 + 1;
    }
    pub fn insert(
        &mut self,
        slots: &mut [Slot],
        file: FileKey,
        block: u64,
        len: usize,
        stats: &mut CacheStats,
    ) -> usize {
        if self.free == 0 && self.used as usize == slots.len() {
            self.remove(slots, at(self.oldest));
            stats.evictions += 1;
            stats.resident -= 1;
        }
        let i = if self.free != 0 {
            let i = at(self.free);
            self.free = slots[i].chain;
            i
        } else {
            self.used += 1;
            at(self.used)
        };
        let b = bucket(&file, block, slots.len());
        slots[i].file = file;
        slots[i].block = block;
        slots[i].len = len;
        slots[i].chain = slots[b].head;
        slots[b].head = i as u32 + 1;
        self.push(slots, i);
        stats.resident += 1;
        i
    }
    pub fn invalidate(
        &mut self,
        slots: &mut [Slot],
        file: &FileKey,
        op: u32,
        offset: u64,
        n: usize,
        stats: &mut CacheStats,
    ) {
        let mut link = self.oldest;
        while link != 0 {
            let i = at(link);
            let s = &slots[i];
            link = s.next;
            if &s.file != file {
                continue;
            }
            let start = s.block * BLOCK as u64;
            // A short final page may grow into a hole on a distant write.
            // For append the serialized update resolves the true offset.
            let affected = if op != WRITE {
                s.len < BLOCK || start + BLOCK as u64 > offset
            } else {
                offset == APPEND
                    || s.len < BLOCK
                    || (start < offset.saturating_add(n as u64) && start + BLOCK as u64 > offset)
            };
            if affected {
                self.remove(slots, i);
                stats.invalidations += 1;
                stats.resident -= 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ALLOCATION, RESIZE};
    fn file(n: u64) -> FileKey {
        FileKey {
            inode: n,
            ..Default::default()
        }
    }
    #[test]
    fn invalidate_boundaries_and_file_isolation() {
        let mut pages: [Slot; 12] = core::array::from_fn(|_| Slot::default());
        let mut d = Directory::empty();
        let mut s = CacheStats::default();
        for id in [1, 2] {
            for b in 0..6 {
                d.insert(
                    &mut pages,
                    file(id),
                    b,
                    if b == 5 { 12 } else { BLOCK },
                    &mut s,
                );
            }
        }
        d.invalidate(&mut pages, &file(1), WRITE, 2 * BLOCK as u64 - 1, 2, &mut s);
        for b in 0..6 {
            assert_eq!(
                d.find(&pages, &file(1), b).is_some(),
                matches!(b, 0 | 3 | 4)
            );
            assert!(d.find(&pages, &file(2), b).is_some());
        }
        d.invalidate(&mut pages, &file(1), RESIZE, 4 * BLOCK as u64, 0, &mut s);
        assert!(d.find(&pages, &file(1), 3).is_some());
        assert!(d.find(&pages, &file(1), 4).is_none());
        d.invalidate(
            &mut pages,
            &file(1),
            ALLOCATION,
            3 * BLOCK as u64 + 1,
            0,
            &mut s,
        );
        assert!(d.find(&pages, &file(1), 3).is_none());
        d.invalidate(&mut pages, &file(2), WRITE, APPEND, 12, &mut s);
        assert_eq!((s.resident, s.invalidations), (1, 11));
    }
    #[test]
    fn racing_fill_is_rejected() {
        let mut f = Fence::default();
        let before = f.snapshot();
        f.begin();
        let during = f.snapshot();
        f.begin();
        f.end();
        assert!(!f.may_fill(f.snapshot()));
        f.end();
        assert!(!f.may_fill(before));
        assert!(!f.may_fill(during));
        let token = f.snapshot();
        assert!(f.may_fill(token));
        f.reset();
        assert!(!f.may_fill(token));
    }
    #[test]
    fn lru_matches_reference_with_collisions_and_reuse() {
        extern crate std;
        let mut slots: [Slot; 17] = core::array::from_fn(|_| Slot::default());
        let mut d = Directory::empty();
        let mut s = CacheStats::default();
        let mut reference = std::vec::Vec::<u64>::new();
        let mut seed = 9u32;
        for i in 0..20000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let b = ((seed >> 16) % 45) as u64;
            if i % 9 == 0 {
                d.invalidate(&mut slots, &file(0), WRITE, b * BLOCK as u64, BLOCK, &mut s);
                reference.retain(|&v| v != b);
            } else {
                if let Some(idx) = d.find(&slots, &file(0), b) {
                    d.touch(&mut slots, idx);
                } else {
                    d.insert(&mut slots, file(0), b, BLOCK, &mut s);
                }
                reference.retain(|&v| v != b);
                reference.push(b);
                if reference.len() > slots.len() {
                    reference.remove(0);
                }
            }
            assert_eq!(reference.len(), s.resident as usize);
            for &v in &reference {
                assert!(d.find(&slots, &file(0), v).is_some())
            }
        }
    }
}
