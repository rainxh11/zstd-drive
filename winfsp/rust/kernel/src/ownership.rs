//! Thread-local IRP ownership for nested cache and filesystem callbacks.
//!
//! A foreign top-level packet can be a perfectly valid IRP. Its driver
//! context still belongs to another driver. Track ownership out of band,
//! without reading that packet or publishing a pointer to a kernel stack.
use crate::wdk::*;
use core::{cell::UnsafeCell, ptr};

#[cfg(not(test))]
const TAG: u32 = u32::from_le_bytes(*b"FspT");
struct Record {
    thread: HANDLE,
    packet: PIRP,
    next: *mut Record,
}
struct Bucket {
    lock: UnsafeCell<KSPIN_LOCK>,
    head: UnsafeCell<Record>,
}
// SAFETY: the nonpaged spin lock protects every record in this bucket.
unsafe impl Sync for Bucket {}
impl Bucket {
    const fn empty() -> Self {
        Self {
            lock: UnsafeCell::new(0),
            head: UnsafeCell::new(Record {
                thread: ptr::null_mut(),
                packet: ptr::null_mut(),
                next: ptr::null_mut(),
            }),
        }
    }
    fn lock(&self) -> Locked<'_> {
        #[cfg(test)]
        {
            // SAFETY: the offline build uses this aligned word solely as an atomic lock.
            let lock = unsafe { core::sync::atomic::AtomicU64::from_ptr(self.lock.get()) };
            while lock.swap(1, core::sync::atomic::Ordering::Acquire) != 0 {
                core::hint::spin_loop();
            }
            Locked(self, 0)
        }
        #[cfg(not(test))]
        // SAFETY: zero initializes an x64 KSPIN_LOCK in nonpaged image data.
        Locked(self, unsafe {
            KeAcquireSpinLockRaiseToDpc(self.lock.get())
        })
    }
}
struct Locked<'a>(&'a Bucket, KIRQL);
impl Locked<'_> {
    fn find(&self, thread: HANDLE) -> *mut Record {
        // SAFETY: only list nodes in this locked bucket are followed.
        unsafe {
            let mut p = self.0.head.get();
            while !p.is_null() && (*p).thread != thread {
                p = (*p).next;
            }
            p
        }
    }
}
impl Drop for Locked<'_> {
    fn drop(&mut self) {
        #[cfg(test)]
        {
            // SAFETY: the test acquired this lock in Bucket::lock.
            let lock = unsafe { core::sync::atomic::AtomicU64::from_ptr(self.0.lock.get()) };
            lock.store(self.1 as u64, core::sync::atomic::Ordering::Release);
        }
        #[cfg(not(test))]
        // SAFETY: this caller acquired the indicated bucket on this CPU.
        unsafe {
            KeReleaseSpinLock(self.0.lock.get(), self.1)
        }
    }
}

static THREADS: [Bucket; 1024] = [const { Bucket::empty() }; 1024];
fn current() -> (&'static Bucket, HANDLE) {
    #[cfg(test)]
    let thread = TEST_THREAD.load(core::sync::atomic::Ordering::Relaxed) as HANDLE;
    #[cfg(not(test))]
    // SAFETY: a thread keeps its unique client ID throughout this call.
    let thread = unsafe { PsGetCurrentThreadId() };
    (&THREADS[(thread.addr() >> 2) & (THREADS.len() - 1)], thread)
}

pub(crate) fn matches(top: PIRP) -> bool {
    if top.is_null() {
        return false;
    }
    let (bucket, thread) = current();
    let guard = bucket.lock();
    let p = guard.find(thread);
    // SAFETY: compare addresses only, even when a queue has consumed the IRP.
    !p.is_null() && unsafe { (*p).packet == top }
}

pub(crate) struct Registration {
    record: *mut Record,
    previous: PIRP,
}
impl Registration {
    pub(crate) fn push(irp: PIRP) -> Self {
        let (bucket, thread) = current();
        let guard = bucket.lock();
        let mut p = guard.find(thread);
        // SAFETY: one registration per thread. Nested calls replace and
        // restore the top address. Only a bucket collision needs pool storage.
        unsafe {
            if p.is_null() {
                let head = bucket.head.get();
                if (*head).thread.is_null() {
                    p = head;
                    (*p).thread = thread;
                } else {
                    drop(guard);
                    p = allocate();
                    if p.is_null() {
                        // There is no outer registration for this thread.
                        // Treat the top as foreign instead of trusting its tags.
                        return Self {
                            record: p,
                            previous: ptr::null_mut(),
                        };
                    }
                    let _guard = bucket.lock();
                    p.write(Record {
                        thread,
                        packet: irp,
                        next: (*head).next,
                    });
                    (*head).next = p;
                    return Self {
                        record: p,
                        previous: ptr::null_mut(),
                    };
                }
            }
            let previous = (*p).packet;
            (*p).packet = irp;
            Self {
                record: p,
                previous,
            }
        }
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        let p = self.record;
        if p.is_null() {
            return;
        }
        let (bucket, _) = current();
        let guard = bucket.lock();
        // SAFETY: scopes are thread-bound and drop in reverse order. Each
        // dynamic record is unlinked before releasing the bucket lock.
        unsafe {
            (*p).packet = self.previous;
            if !self.previous.is_null() {
                return;
            }
            let mut prev = bucket.head.get();
            if p == prev {
                (*p).thread = ptr::null_mut();
                return;
            }
            while !prev.is_null() && (*prev).next != p {
                prev = (*prev).next;
            }
            if !prev.is_null() {
                (*prev).next = (*p).next;
                drop(guard);
                free(p);
            }
        }
    }
}

#[cfg(not(test))]
fn allocate() -> *mut Record {
    // SAFETY: the registration lives in nonpaged storage until pop.
    unsafe { ExAllocatePool2(0x40, size_of::<Record>() as u64, TAG).cast() }
}
#[cfg(not(test))]
unsafe fn free(p: *mut Record) {
    // SAFETY: the caller unlinked the sole heap allocation for this thread.
    unsafe { ExFreePoolWithTag(p.cast(), TAG) }
}
#[cfg(test)]
extern crate std;
#[cfg(test)]
static TEST_THREAD: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(4);
#[cfg(test)]
fn allocate() -> *mut Record {
    std::boxed::Box::into_raw(std::boxed::Box::<Record>::new_uninit()).cast()
}
#[cfg(test)]
unsafe fn free(p: *mut Record) {
    // SAFETY: allocate supplied this record, initialized before publication.
    drop(unsafe { std::boxed::Box::from_raw(p) });
}

#[test]
fn nested_ownership_and_bucket_collisions() {
    use core::sync::atomic::Ordering::Relaxed;
    let a = 4;
    let b = 4 + 4 * THREADS.len();
    let outer = 0x10000usize as PIRP;
    let inner = 0x20000usize as PIRP;
    TEST_THREAD.store(a, Relaxed);
    assert!(!matches(outer));
    let first = Registration::push(outer);
    assert!(matches(outer));
    {
        let _nested = Registration::push(inner);
        assert!(!matches(outer));
        assert!(matches(inner));
    }
    assert!(matches(outer));
    TEST_THREAD.store(b, Relaxed);
    assert!(!matches(outer));
    let second = Registration::push(inner);
    assert!(matches(inner));
    TEST_THREAD.store(a, Relaxed);
    assert!(matches(outer));
    drop(first);
    assert!(!matches(outer));
    TEST_THREAD.store(b, Relaxed);
    assert!(matches(inner));
    drop(second);
    assert!(!matches(inner));
}
