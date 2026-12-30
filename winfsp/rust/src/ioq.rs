//! Allocation-free queue transitions from sys/ioq.c. Calls are serialized by
//! the owner. No Windows callbacks or completion routines run inside a mutation.
//! Every live item keeps its slot through handoffs. Only remove returns ownership.
use crate::status::*;
use core::num::{NonZeroU32, NonZeroU64};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Pending,
    Processing,
    Retried,
}

struct Entry<T> {
    item: T,
    hint: NonZeroU64,
    expires: Option<u64>,
    state: State,
    prev: Option<usize>,
    next: Option<usize>,
}
pub struct Slot<T>(Option<Entry<T>>, Option<usize>);
impl<T> Slot<T> {
    pub const EMPTY: Self = Self(None, None);
}
#[derive(Clone, Copy, Default)]
struct Fifo {
    first: Option<usize>,
    last: Option<usize>,
    len: usize,
}

/// Hints are opaque to the WinFsp DLL. A monotonically increasing generation
/// prevents a delayed response from completing a later request in the same slot.
pub struct Queue<'a, T> {
    slots: &'a mut [Slot<T>],
    lists: [Fifo; 3],
    capacity: NonZeroU32,
    timeout_seconds: u64,
    generation: u64,
    free: Option<usize>,
    stopped: bool,
}

impl<'a, T> Queue<'a, T> {
    pub fn new(
        slots: &'a mut [Slot<T>],
        capacity: NonZeroU32,
        timeout_ms: u32,
    ) -> Result<Self, Status> {
        if slots.len() < capacity.get() as usize || slots.iter().any(|s| s.0.is_some()) {
            return Err(INVALID_PARAMETER);
        }
        let mut free = None;
        for (i, slot) in slots.iter_mut().enumerate().rev() {
            slot.1 = free;
            free = Some(i);
        }
        Ok(Self {
            free,
            slots,
            capacity,
            timeout_seconds: (timeout_ms as u64).div_ceil(1000),
            lists: [Fifo::default(); 3],
            generation: 0,
            stopped: false,
        })
    }
    pub fn pending(&self) -> usize {
        self.lists[State::Pending as usize].len
    }
    pub fn processing(&self) -> usize {
        self.lists[State::Processing as usize].len
    }
    pub fn retried(&self) -> usize {
        self.lists[State::Retried as usize].len
    }
    pub fn above_watermark(&self, percent: u32) -> bool {
        self.pending() as u64 * 100 / self.capacity.get() as u64 > percent as u64
    }
    fn at(&self, i: usize) -> &Entry<T> {
        self.slots[i].0.as_ref().unwrap()
    }
    fn at_mut(&mut self, i: usize) -> &mut Entry<T> {
        self.slots[i].0.as_mut().unwrap()
    }
    fn lookup(&self, hint: NonZeroU64, state: State) -> Option<usize> {
        let i = ((hint.get() - 1) % self.slots.len() as u64) as usize;
        let entry = self.slots[i].0.as_ref()?;
        (entry.hint == hint && entry.state == state).then_some(i)
    }
    fn link(&mut self, i: usize, state: State) {
        let last = self.lists[state as usize].last;
        let entry = self.at_mut(i);
        entry.state = state;
        entry.prev = last;
        entry.next = None;
        if let Some(prev) = last {
            self.at_mut(prev).next = Some(i);
        }
        let list = &mut self.lists[state as usize];
        if list.first.is_none() {
            list.first = Some(i);
        }
        list.last = Some(i);
        list.len += 1;
    }
    fn unlink(&mut self, i: usize) {
        let e = self.at(i);
        let (prev, next, state) = (e.prev, e.next, e.state);
        if let Some(p) = prev {
            self.at_mut(p).next = next;
        }
        if let Some(n) = next {
            self.at_mut(n).prev = prev;
        }
        let list = &mut self.lists[state as usize];
        if prev.is_none() {
            list.first = next;
        }
        if next.is_none() {
            list.last = prev;
        }
        list.len -= 1;
    }
    fn remove(&mut self, i: usize) -> T {
        self.unlink(i);
        self.slots[i].1 = self.free;
        self.free = Some(i);
        self.slots[i].0.take().unwrap().item
    }

    /// Storage must be allocated before the queue lock is entered. Best effort
    /// skips the normal pending limit and expiration, never the storage limit.
    pub fn post(
        &mut self,
        item: T,
        now_ticks: u64,
        best_effort: bool,
    ) -> Result<NonZeroU64, (Status, T)> {
        if self.stopped {
            return Err((CANCELLED, item));
        }
        if !best_effort && self.pending() >= self.capacity.get() as usize {
            return Err((INSUFFICIENT_RESOURCES, item));
        }
        let Some(i) = self.free else {
            return Err((INSUFFICIENT_RESOURCES, item));
        };
        let n = self.slots.len() as u64;
        let Some(hint) = self
            .generation
            .checked_add(i as u64 + 1)
            .and_then(NonZeroU64::new)
        else {
            return Err((INSUFFICIENT_RESOURCES, item));
        };
        self.generation = self.generation.saturating_add(n);
        self.free = self.slots[i].1.take();
        let expires = (!best_effort).then_some(now_ticks / 10_000_000 + self.timeout_seconds);
        self.slots[i].0 = Some(Entry {
            item,
            hint,
            expires,
            state: State::Pending,
            prev: None,
            next: None,
        });
        self.link(i, State::Pending);
        Ok(hint)
    }

    pub fn cancel(&mut self, hint: NonZeroU64) -> Option<T> {
        let i = self.lookup(hint, State::Pending)?;
        Some(self.remove(i))
    }
    pub fn expire(&mut self, now_ticks: u64) -> Option<T> {
        if self.stopped {
            return None;
        }
        let mut index = self.lists[State::Pending as usize].first;
        while let Some(i) = index {
            let e = self.at(i);
            if let Some(deadline) = e.expires {
                return (deadline <= now_ticks / 10_000_000).then(|| self.remove(i));
            }
            index = e.next;
        }
        None
    }
    /// Select under the queue lock. The caller must not retain a borrowed item
    /// past lock release or run blocking preparation from this method.
    pub fn start(&mut self, boundary: Option<NonZeroU64>) -> Option<(NonZeroU64, &mut T)> {
        let i = self.lists[State::Pending as usize].first?;
        let hint = self.at(i).hint;
        if self.stopped || Some(hint) == boundary {
            return None;
        }
        self.unlink(i);
        self.link(i, State::Processing);
        Some((hint, &mut self.at_mut(i).item))
    }
    pub fn finish(&mut self, hint: NonZeroU64) -> Option<T> {
        if self.stopped {
            return None;
        }
        let i = self.lookup(hint, State::Processing)?;
        Some(self.remove(i))
    }
    pub fn defer_completion(&mut self, hint: NonZeroU64) -> bool {
        if self.stopped {
            return false;
        }
        let Some(i) = self.lookup(hint, State::Processing) else {
            return false;
        };
        self.unlink(i);
        self.link(i, State::Retried);
        true
    }
    pub fn next_retry(&mut self, boundary: Option<NonZeroU64>) -> Option<T> {
        let i = self.lists[State::Retried as usize].first?;
        if self.stopped || Some(self.at(i).hint) == boundary {
            return None;
        }
        Some(self.remove(i))
    }
    /// STOP0 keeps mappings and ownership intact while dispatchers exit.
    pub fn stop(&mut self) {
        self.stopped = true;
    }
    pub fn stopped(&self) -> bool {
        self.stopped
    }
    /// STOP. Only the owner may call this after dispatchers have joined.
    pub fn drain_one(&mut self) -> Option<T> {
        if !self.stopped {
            return None;
        }
        let i = self.lists.iter().find_map(|q| q.first)?;
        Some(self.remove(i))
    }
}
