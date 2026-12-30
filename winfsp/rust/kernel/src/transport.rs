//! Native transaction ownership. Only queue removals return ownership.
//! A hint is a monotonic token and never discloses a kernel address.
use crate::{dispatch, queue, wdk::*};
use core::{
    num::NonZeroU64,
    ptr,
    sync::atomic::{AtomicU64, Ordering},
};
use winfsp_driver::{
    status::*,
    wire::{self, Reply},
};
const TAG: u32 = u32::from_le_bytes(*b"FspR");
const NONPAGED: u64 = 0x40;
static SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn next_hint(seq: &AtomicU64) -> Result<NonZeroU64, Status> {
    // Leave the counter exhausted instead of reusing a value.
    seq.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
        .ok()
        .and_then(NonZeroU64::new)
        .ok_or(INSUFFICIENT_RESOURCES)
}

fn encoded_length(out: &[u8], len: usize, hint: NonZeroU64) -> Result<usize, Status> {
    if !(wire::REQUEST..=wire::REQUEST_MAX).contains(&len)
        || out.len() < len.next_multiple_of(8)
        || out.get(2..4) != Some(&(len as u16).to_le_bytes())
        || out.get(8..16) != Some(&hint.get().to_le_bytes())
    {
        return Err(INTERNAL_ERROR);
    }
    Ok(len.next_multiple_of(8))
}

/// Per-request state moves into a pinned nonpaged allocation before posting.
/// # Safety
/// Fields needed during cancellation must be nonpaged. The owner must keep
/// its device and file references until Drop, which runs at PASSIVE_LEVEL.
/// Neither method may complete, repost, free, or retain the IRP.
pub unsafe trait Operation: Sized {
    /// # Safety
    /// Called once on a dequeued IRP in the dispatcher process.
    unsafe fn encode(
        &mut self,
        irp: PIRP,
        hint: NonZeroU64,
        out: &mut [u8],
    ) -> Result<usize, Status>;
    /// # Safety
    /// Called once on an exclusively owned IRP with a copied response or error.
    unsafe fn finish(&mut self, irp: PIRP, result: Result<&Reply<'_>, Status>) -> (Status, usize);
    /// True only for a consumed intermediate reply that needs another
    /// request under the existing resource grant (e.g. directory filtering).
    fn again(&self) -> bool {
        false
    }
    /// An asynchronous FsRtl callback has taken ownership of the packet.
    /// Its worker waits on this separate allocation until the finalizer
    /// has relinquished every borrow of the operation and restored the thread.
    fn suspended(&self) -> PKEVENT {
        ptr::null_mut()
    }
}
#[repr(C, align(16))]
struct Header {
    irp: PIRP,
    queue: *mut queue::Queue,
    expiration: u64,
    work: PIO_WORKITEM,
    encode: unsafe fn(*mut Header, NonZeroU64, &mut [u8]) -> Result<usize, Status>,
    finish: unsafe fn(*mut Header, Result<&Reply<'_>, Status>),
}
#[repr(C)]
struct Owned<T> {
    header: Header,
    state: T,
    // Fields drop in declaration order, after the operation's finalizer.
    _volume: crate::volume::Reference,
}
unsafe fn fetch(irp: PIRP) -> *mut Header {
    // SAFETY: our slot stores the aligned allocation with four tag bits.
    unsafe { (*dispatch::slot(irp)).map_addr(|a| a & !15).cast() }
}
unsafe fn encode<T: Operation>(
    p: *mut Header,
    hint: NonZeroU64,
    out: &mut [u8],
) -> Result<usize, Status> {
    // SAFETY: this function is installed only on an Owned<T> and the CSQ handed it off.
    unsafe { (*p.cast::<Owned<T>>()).state.encode((*p).irp, hint, out) }
}
unsafe fn finish<T: Operation>(p: *mut Header, result: Result<&Reply<'_>, Status>) {
    // SAFETY: the unique owner is now off all CSQs. Run finalizers while
    // the IRP, MDL, device and tagged state are still valid.
    unsafe {
        let irp = (*p).irp;
        let scope = dispatch::DispatchScope::resume(irp);
        let state = ptr::addr_of_mut!((*p.cast::<Owned<T>>()).state);
        let (mut status, mut info) = (*state).finish(irp, result);
        let gate = (*state).suspended();
        if !gate.is_null() {
            drop(scope);
            KeSetEvent(gate, 0, 0);
            return;
        }
        if (*state).again() {
            let st = queue::post((*p).queue, irp, (*p).expiration, false);
            if st >= 0 {
                return;
            }
            (status, info) = (*state).finish(irp, Err(Status(st as u32)));
        }
        let work = (*p).work;
        ptr::drop_in_place(p.cast::<Owned<T>>());
        *dispatch::slot(irp) = ptr::null_mut();
        IoFreeWorkItem(work);
        ExFreePoolWithTag(p.cast(), TAG);
        drop(scope);
        // A synchronous insertion failure can resume the outer dispatch's
        // own IRP. Do not let nested completion see a stale top-level IRP.
        // The outer scope will restore its original parent when it exits.
        if IoGetTopLevelIrp() == irp {
            IoSetTopLevelIrp(ptr::null_mut());
        }
        dispatch::complete(irp, status, info);
    }
}
/// # Safety
/// Called once by the passive worker after waiting on the operation's
/// suspension event. Only the worker owns this packet and the transport slot.
#[cfg(not(test))]
pub(crate) unsafe fn resume(irp: PIRP, status: Status) {
    // SAFETY: the original transport allocation and its references remain live.
    unsafe {
        let p = fetch(irp);
        ((*p).finish)(p, Err(status));
    }
}
unsafe extern "C" fn cancel_worker(_: PDEVICE_OBJECT, context: PVOID) {
    // SAFETY: queued once by cancel. IoFreeWorkItem is legal from its worker.
    unsafe {
        let p = context.cast::<Header>();
        ((*p).finish)(p, Err(CANCELLED));
    }
}
/// # Safety
/// Only pass requests removed from this transport's CSQs. Never call twice.
pub unsafe extern "C" fn cancel(_: PVOID, irp: PIRP) {
    // SAFETY: all cancellation work was reserved before insertion, including
    // for cancellation at DISPATCH_LEVEL under low-memory conditions.
    unsafe {
        let p = fetch(irp);
        IoQueueWorkItem(
            (*p).work,
            Some(cancel_worker),
            _WORK_QUEUE_TYPE_DelayedWorkQueue,
            p.cast(),
        );
    }
}
/// # Safety
/// Called at PASSIVE_LEVEL with exclusive initialized slot 2, locked pages,
/// and a live volume device and queue configured with cancel. The caller
/// must hold volume rundown through handoff. On returned error the
/// caller still owns the IRP. On success always return STATUS_PENDING.
pub unsafe fn post<T: Operation>(
    device: PDEVICE_OBJECT,
    q: *mut queue::Queue,
    irp: PIRP,
    state: T,
    expires: u64,
    best_effort: bool,
) -> Result<(), (Status, T)> {
    const {
        assert!(align_of::<Owned<T>>() <= 16);
    }
    // SAFETY: allocations have pool alignment. No callback can access the
    // IRP before posting. A failed insertion returns ownership to this path.
    unsafe {
        let slot = dispatch::slot(irp);
        let tags = (*slot).addr();
        if tags > 15 {
            return Err((INTERNAL_ERROR, state));
        }
        let ext = (*device)
            .DeviceExtension
            .cast::<crate::devices::Extension>();
        if ext.is_null() || (*ext).kind != crate::devices::Kind::Volume {
            return Err((INVALID_DEVICE_REQUEST, state));
        }
        let Some(volume) = crate::volume::reference((*ext).context.cast()) else {
            return Err((CANCELLED, state));
        };
        if ptr::addr_of_mut!((*volume.as_ptr()).queue).cast::<queue::Queue>() != q {
            return Err((INVALID_PARAMETER, state));
        }
        let p = ExAllocatePool2(NONPAGED, size_of::<Owned<T>>() as u64, TAG).cast::<Owned<T>>();
        if p.is_null() {
            return Err((INSUFFICIENT_RESOURCES, state));
        }
        let work = IoAllocateWorkItem(device);
        if work.is_null() {
            ExFreePoolWithTag(p.cast(), TAG);
            return Err((INSUFFICIENT_RESOURCES, state));
        }
        let expires = if expires == 0 && !best_effort {
            let mut stamp = 0;
            let timeout = (*volume.as_ptr()).params.timeout_ms();
            KeQueryInterruptTimePrecise(&mut stamp).saturating_add(timeout as u64 * 10_000)
        } else {
            expires
        };
        p.write(Owned {
            header: Header {
                irp,
                queue: q,
                expiration: expires,
                work,
                encode: encode::<T>,
                finish: finish::<T>,
            },
            state,
            _volume: volume,
        });
        *slot = p.map_addr(|a| a | tags).cast();
        (*dispatch::stack(irp)).Control |= SL_PENDING_RETURNED as u8;
        let result = queue::post(q, irp, expires, best_effort);
        if result < 0 {
            // Pending has already been marked. Complete locally and still
            // return pending, including queue stop and capacity failures.
            finish::<T>(p.cast(), Err(Status(result as u32)));
        }
        Ok(())
    }
}

struct Dispatch(*mut queue::Queue);
impl Drop for Dispatch {
    fn drop(&mut self) {
        // SAFETY: exactly one matching begin_dispatch with live queue.
        unsafe {
            queue::end_dispatch(self.0);
        }
    }
}
/// Complete copied replies, then prepare requests for the current dispatcher.
/// # Safety
/// At PASSIVE_LEVEL, hold the volume reference until return. Input and
/// output are exclusive resident kernel buffers. Do not alias user memory.
pub unsafe fn transact(
    q: *mut queue::Queue,
    mut input: &[u8],
    out: &mut [u8],
    batch: bool,
) -> Result<usize, Status> {
    wire::validate_buffers(input.len(), out.len(), batch)?;
    // SAFETY: participation in the shutdown gate covers every dequeue,
    // operation callback, and handoff to the in-flight list.
    unsafe {
        if !queue::begin_dispatch(q) {
            return Err(CANCELLED);
        }
        let _dispatch = Dispatch(q);
        while !input.is_empty() {
            let (reply, tail) = Reply::consume(input)?;
            input = tail;
            if let Some(hint) = reply.hint {
                let irp = queue::finish_flight(q, hint.get());
                if !irp.is_null() {
                    let p = fetch(irp);
                    ((*p).finish)(p, Ok(&reply));
                }
            }
        }
        let mut written = 0;
        while out.len() - written >= wire::REQUEST_MAX {
            let irp = queue::next_pending(q, ptr::null_mut());
            if irp.is_null() {
                break;
            }
            let p = fetch(irp);
            let dst = &mut out[written..written + wire::REQUEST_MAX];
            let result = next_hint(&SEQUENCE).and_then(|hint| {
                let len = ((*p).encode)(p, hint, dst)?;
                let bytes = encoded_length(dst, len, hint)?;
                dst[len..bytes].fill(0);
                if !queue::start_flight(q, irp, hint.get()) {
                    return Err(CANCELLED);
                }
                // No more access to the IRP after successful handoff.
                Ok(bytes)
            });
            match result {
                Ok(bytes) => {
                    written += bytes;
                    if !batch {
                        break;
                    }
                }
                Err(status) => ((*p).finish)(p, Err(status)),
            }
        }
        Ok(written)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hint_exhaustion_and_format() {
        let seq = AtomicU64::new(u64::MAX - 1);
        let hint = next_hint(&seq).unwrap();
        assert_eq!(hint.get(), u64::MAX - 1);
        assert_eq!(next_hint(&seq), Err(INSUFFICIENT_RESOURCES));
        assert_eq!(next_hint(&seq), Err(INSUFFICIENT_RESOURCES));
        let mut dst = [0u8; 96];
        dst[..88].copy_from_slice(&wire::Request::close(hint, 2, 3).0);
        assert_eq!(encoded_length(&dst, 88, hint), Ok(88));
        for len in [0, 87, 89, 97, usize::MAX] {
            assert_eq!(encoded_length(&dst, len, hint), Err(INTERNAL_ERROR));
        }
        dst[2] = 89;
        assert_eq!(encoded_length(&dst, 89, hint), Ok(96));
        assert_eq!(encoded_length(&dst[..95], 89, hint), Err(INTERNAL_ERROR));
        dst[8] ^= 1;
        assert_eq!(encoded_length(&dst, 89, hint), Err(INTERNAL_ERROR));
    }
}
