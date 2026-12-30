//! A bounded FIFO of synchronous requests for the sole namespace writer.
//! The callback keeps its own input, so WinFsp buffers never cross threads.
//! Only admission and handoff hold the queue mutex. Index and codec work run
//! with exclusive ownership of the engine, outside the critical section.
use crate::{Result, StoreError::Latched};
use std::{
    ops::{Deref, DerefMut},
    sync::{Condvar, Mutex},
};

pub struct WriterQueue<T> {
    inner: Mutex<Slot<T>>,
    ready: Condvar,
    capacity: u64,
}
struct Slot<T> {
    state: Option<Box<T>>,
    next: u64,
    serving: u64,
    failed: bool,
}
pub struct Writer<'a, T> {
    queue: &'a WriterQueue<T>,
    state: Option<Box<T>>,
}
impl<T> WriterQueue<T> {
    pub fn new(value: T, capacity: u64) -> Self {
        Self {
            inner: Mutex::new(Slot {
                state: Some(Box::new(value)),
                next: 0,
                serving: 0,
                failed: false,
            }),
            ready: Condvar::new(),
            capacity: capacity.max(1),
        }
    }
    pub fn enter(&self) -> Result<Writer<'_, T>> {
        let mut slot = self.inner.lock().map_err(|_| Latched)?;
        while !slot.failed && slot.next.wrapping_sub(slot.serving) >= self.capacity {
            slot = self.ready.wait(slot).map_err(|_| Latched)?;
        }
        if slot.failed {
            return Err(Latched);
        }
        let ticket = slot.next;
        slot.next = slot.next.wrapping_add(1);
        while !slot.failed && slot.serving != ticket {
            slot = self.ready.wait(slot).map_err(|_| Latched)?;
        }
        if slot.failed {
            return Err(Latched);
        }
        let value = slot.state.take().ok_or(Latched)?;
        Ok(Writer {
            queue: self,
            state: Some(value),
        })
    }
    pub fn into_inner(self) -> Result<T> {
        let slot = self.inner.into_inner().map_err(|_| Latched)?;
        if slot.failed || slot.serving != slot.next {
            return Err(Latched);
        }
        Ok(*slot.state.ok_or(Latched)?)
    }
}
impl<T> Deref for Writer<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.state
            .as_deref()
            .expect("state is returned only on drop")
    }
}
impl<T> DerefMut for Writer<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.state
            .as_deref_mut()
            .expect("state is returned only on drop")
    }
}
impl<T> Drop for Writer<'_, T> {
    fn drop(&mut self) {
        let mut slot = self.queue.inner.lock().unwrap_or_else(|e| e.into_inner());
        slot.failed |= std::thread::panicking();
        slot.state = self.state.take();
        slot.serving = slot.serving.wrapping_add(1);
        drop(slot);
        self.queue.ready.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        thread,
        time::{Duration, Instant},
    };
    #[test]
    fn barrier_waits_for_admitted_work() {
        let queue = WriterQueue::new(Vec::new(), 3);
        let mut active = queue.enter().unwrap();
        thread::scope(|scope| {
            for i in 1..=3 {
                let queue = &queue;
                scope.spawn(move || queue.enter().unwrap().push(i));
                let start = Instant::now();
                while queue.inner.lock().unwrap().next < (i + 1).min(3) {
                    assert!(start.elapsed() < Duration::from_secs(5));
                    thread::yield_now();
                }
            }
            active.push(0);
            drop(active);
        });
        assert_eq!(queue.into_inner().unwrap(), vec![0, 1, 2, 3]);
    }
    #[test]
    fn unwind_refuses_further_access() {
        let queue = WriterQueue::new(0, 1);
        let _ = std::panic::catch_unwind(|| {
            let _state = queue.enter().unwrap();
            panic!("simulated interruption");
        });
        assert!(matches!(queue.enter(), Err(Latched)));
        assert!(matches!(queue.into_inner(), Err(Latched)));
    }
}
