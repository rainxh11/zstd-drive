//! A redirected FILE_OBJECT can retain the system MUP device. Resolve it by
//! identity before interpreting either context as a driver-owned pointer.
use crate::wdk::*;
use core::{cell::UnsafeCell, ptr};
#[cfg(not(test))]
use winfsp_driver::status::{INSUFFICIENT_RESOURCES, INTERNAL_ERROR, Status};

const TAG: u32 = u32::from_le_bytes(*b"FspR");
struct Route {
    file: PFILE_OBJECT,
    device: PDEVICE_OBJECT,
    next: *mut Route,
}
struct Bucket {
    lock: UnsafeCell<KSPIN_LOCK>,
    head: UnsafeCell<*mut Route>,
}
// SAFETY: only the spin-lock holder can traverse or update the nonpaged list.
unsafe impl Sync for Bucket {}
static ROUTES: [Bucket; 256] = [const {
    Bucket {
        lock: UnsafeCell::new(0),
        head: UnsafeCell::new(ptr::null_mut()),
    }
}; 256];

impl Bucket {
    fn for_file(file: PFILE_OBJECT) -> &'static Self {
        &ROUTES[((file.addr() >> 4) ^ (file.addr() >> 12)) & (ROUTES.len() - 1)]
    }
    // Invoke a nonblocking callback with the link naming file, or the
    // empty tail link. The callback must not retain the link.
    fn with<R>(&self, file: PFILE_OBJECT, f: impl FnOnce(&mut *mut Route) -> R) -> R {
        // SAFETY: the lock serializes traversal with unlink and deallocation.
        unsafe {
            let old = KeAcquireSpinLockRaiseToDpc(self.lock.get());
            let link = find(self.head.get(), file);
            let result = f(&mut *link);
            KeReleaseSpinLock(self.lock.get(), old);
            result
        }
    }
}

unsafe fn find(mut link: *mut *mut Route, file: PFILE_OBJECT) -> *mut *mut Route {
    // SAFETY: the caller owns every link until the operation is done.
    unsafe {
        while !(*link).is_null() && (**link).file != file {
            link = ptr::addr_of_mut!((**link).next);
        }
        link
    }
}

/// # Safety
/// The caller pins both objects through unbind, including on create rollback.
#[cfg(not(test))]
pub(crate) unsafe fn bind(file: PFILE_OBJECT, device: PDEVICE_OBJECT) -> Result<(), Status> {
    // SAFETY: allocate before raising IRQL. Ownership passes to the list only
    // after successful insertion and no concurrent caller can replace a route.
    unsafe {
        let entry = ExAllocatePool2(0x40, size_of::<Route>() as u64, TAG).cast::<Route>();
        if entry.is_null() {
            return Err(INSUFFICIENT_RESOURCES);
        }
        entry.write(Route {
            file,
            device,
            next: ptr::null_mut(),
        });
        let added = Bucket::for_file(file).with(file, |link| {
            if !link.is_null() {
                return false;
            }
            *link = entry;
            true
        });
        if !added {
            ExFreePoolWithTag(entry.cast(), TAG);
            return Err(INTERNAL_ERROR);
        }
        Ok(())
    }
}

/// # Safety
/// Called once by the owner before dropping the file object's volume reference.
pub(crate) unsafe fn unbind(file: PFILE_OBJECT) {
    // SAFETY: only the thread removing the link owns the allocation.
    unsafe {
        let removed = Bucket::for_file(file).with(file, |link| {
            let p = *link;
            if !p.is_null() {
                *link = (*p).next;
            }
            p
        });
        if !removed.is_null() {
            ExFreePoolWithTag(removed.cast(), TAG);
        }
    }
}

/// Return an owned device reference or null. The caller releases the reference.
pub(crate) fn lookup(file: PFILE_OBJECT) -> PDEVICE_OBJECT {
    Bucket::for_file(file).with(file, |link| {
        if link.is_null() {
            return ptr::null_mut();
        }
        // SAFETY: a bound route pins its device until unbind takes the lock.
        unsafe {
            let device = (**link).device;
            ObfReferenceObject(device.cast());
            device
        }
    })
}

#[test]
fn collision_unlink_and_file_object_reuse() {
    let a = ptr::without_provenance_mut(0x1000);
    let b = ptr::without_provenance_mut(0x2010);
    let mut last = Route {
        file: b,
        device: ptr::null_mut(),
        next: ptr::null_mut(),
    };
    let mut first = Route {
        file: a,
        device: ptr::null_mut(),
        next: &mut last,
    };
    let mut head = ptr::addr_of_mut!(first);
    // SAFETY: local list, both nodes and the head remain live.
    unsafe {
        assert_eq!(*find(&mut head, b), ptr::addr_of_mut!(last));
        let link = find(&mut head, a);
        *link = (**link).next;
        assert!((*find(&mut head, a)).is_null());
        assert_eq!(*find(&mut head, b), ptr::addr_of_mut!(last));
        first.next = ptr::null_mut();
        *find(&mut head, a) = ptr::addr_of_mut!(first);
        assert_eq!(*find(&mut head, a), ptr::addr_of_mut!(first));
    }
}
