//! Cancel-safe pending IRPs and protected, non-cancelable in-flight IRPs.
//! Queue and callback storage are nonpaged, pinned and remain alive until all
//! dispatchers and cancellation callbacks finish. All callbacks may run at DISPATCH_LEVEL.
use crate::wdk::*;
use core::{mem, ptr};
const CANCELLED: NTSTATUS = 0xc0000120u32 as i32;
const NO_MEMORY: NTSTATUS = 0xc000009au32 as i32;
const INVALID: NTSTATUS = 0xc000000du32 as i32;
fn accepts_publication(stopped: bool) -> bool {
    !stopped
}

/// Callback must only queue preallocated work; it must never complete the IRP
/// or reacquire the CSQ lock inline. It can be invoked while insertion is active.
pub type CancelCallback = unsafe extern "C" fn(context: PVOID, irp: PIRP);
#[repr(C)]
pub struct Queue {
    csq: IO_CSQ, // first: CONTAINING_RECORD
    flight_csq: IO_CSQ,
    retry_csq: IO_CSQ,
    lock: KSPIN_LOCK,
    rundown_lock: KSPIN_LOCK,
    pending: LIST_ENTRY,
    flight: LIST_ENTRY,
    retry: LIST_ENTRY,
    pub event: KEVENT,
    dispatch_join: KEVENT,
    callbacks_join: KEVENT,
    removal_progress: KEVENT,
    capacity: u32,
    pending_count: u32,
    dispatchers: u32,
    outstanding: u32,
    stopped: bool,
    cancel: CancelCallback,
    cancel_context: PVOID,
}
#[repr(C)]
struct Peek {
    mode: u8,
    boundary: PIRP,
    now: u64,
    hint: u64,
}
const _: () = assert!(mem::offset_of!(Queue, csq) == 0);
unsafe fn entry(irp: PIRP) -> *mut LIST_ENTRY {
    // SAFETY: caller provides a live IRP whose overlay list is queue-owned.
    unsafe { ptr::addr_of_mut!((*irp).Tail.Overlay.__bindgen_anon_2.ListEntry) }
}
unsafe fn irp_of(entry: *mut LIST_ENTRY) -> PIRP {
    // SAFETY: entries in these lists are exclusively IRP overlay list entries.
    unsafe {
        entry
            .cast::<u8>()
            .sub(mem::offset_of!(
                IRP,
                Tail.Overlay.__bindgen_anon_2.ListEntry
            ))
            .cast()
    }
}
unsafe fn ctx(irp: PIRP, n: usize) -> *mut PVOID {
    // SAFETY: caller owns the IRP and n is one of its four context slots.
    unsafe {
        ptr::addr_of_mut!(
            (*irp)
                .Tail
                .Overlay
                .__bindgen_anon_1
                .__bindgen_anon_1
                .DriverContext[n]
        )
    }
}
unsafe fn link_tail(head: *mut LIST_ENTRY, item: *mut LIST_ENTRY) {
    // SAFETY: caller holds the queue lock and both pointers are live list nodes.
    unsafe {
        let last = (*head).Blink;
        (*item).Flink = head;
        (*item).Blink = last;
        (*last).Flink = item;
        (*head).Blink = item;
    }
}
unsafe fn unlink(item: *mut LIST_ENTRY) {
    // SAFETY: caller holds the queue lock and item is linked in this queue.
    unsafe {
        let prev = (*item).Blink;
        let next = (*item).Flink;
        (*prev).Flink = next;
        (*next).Blink = prev;
    }
}
unsafe fn signal(q: *mut Queue) {
    // SAFETY: caller holds the spin lock and the event is initialized.
    unsafe {
        if (*q).pending_count != 0 || (*q).stopped {
            KeSetEvent(ptr::addr_of_mut!((*q).event), 1, 0);
        } else {
            KeClearEvent(ptr::addr_of_mut!((*q).event));
        }
    }
}
// Called with the queue lock held. An outstanding count is retained from
// insertion until either a normal detach returns or cancellation completes.
unsafe fn retain_irp(q: *mut Queue) -> bool {
    // SAFETY: queue storage is pinned; separate lock is legal even when the
    // I/O manager invokes the insertion callback under the queue lock.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).rundown_lock));
        let ok = (*q).outstanding != u32::MAX;
        if ok {
            (*q).outstanding += 1;
            KeClearEvent(ptr::addr_of_mut!((*q).callbacks_join));
        }
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).rundown_lock), old);
        ok
    }
}
unsafe fn release_irp(q: *mut Queue) {
    // SAFETY: an inserted IRP owns one count; queue storage is pinned.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).rundown_lock));
        (*q).outstanding -= 1;
        if (*q).outstanding == 0 {
            KeSetEvent(ptr::addr_of_mut!((*q).callbacks_join), 0, 0);
        }
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).rundown_lock), old);
    }
}
unsafe extern "C" fn acquire(csq: PIO_CSQ, old: PKIRQL) {
    // SAFETY: IO manager invokes this only with our live initialized CSQ.
    unsafe {
        let q = csq.cast::<Queue>();
        *old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
    }
}
unsafe extern "C" fn release(csq: PIO_CSQ, old: KIRQL) {
    // SAFETY: this matches the IO manager's acquire callback.
    unsafe {
        let q = csq.cast::<Queue>();
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
    }
}
unsafe extern "C" fn insert(csq: PIO_CSQ, irp: PIRP, context: PVOID) -> NTSTATUS {
    // SAFETY: IO manager holds this CSQ's lock and owns the IRP during insertion.
    unsafe {
        let q = csq.cast::<Queue>();
        if !accepts_publication((*q).stopped) {
            return CANCELLED;
        }
        if context.is_null() && (*q).pending_count >= (*q).capacity {
            return NO_MEMORY;
        }
        if (*q).pending_count == u32::MAX || !retain_irp(q) {
            return NO_MEMORY;
        }
        link_tail(ptr::addr_of_mut!((*q).pending), entry(irp));
        (*q).pending_count += 1;
        signal(q);
        0
    }
}
unsafe extern "C" fn remove(csq: PIO_CSQ, irp: PIRP) {
    // SAFETY: IO manager holds the CSQ lock and the IRP is linked there.
    unsafe {
        let q = csq.cast::<Queue>();
        unlink(entry(irp));
        (*q).pending_count -= 1;
        KeSetEvent(ptr::addr_of_mut!((*q).removal_progress), 0, 0);
        signal(q);
    }
}
unsafe extern "C" fn peek(csq: PIO_CSQ, prior: PIRP, context: PVOID) -> PIRP {
    // SAFETY: IO manager holds the CSQ lock; optional peek context is caller-owned.
    unsafe {
        let q = csq.cast::<Queue>();
        let head = ptr::addr_of_mut!((*q).pending);
        let p = if context.is_null() {
            None
        } else {
            Some(&*context.cast::<Peek>())
        };
        let mode = p.map_or(0, |p| p.mode);
        if mode == 2 {
            if !(*q).stopped {
                return ptr::null_mut();
            }
        } else if (*q).stopped {
            return ptr::null_mut();
        }
        let mut e = if prior.is_null() {
            (*head).Flink
        } else {
            (*entry(prior)).Flink
        };
        while e != head {
            let irp = irp_of(e);
            if mode == 0 && p.is_some_and(|p| p.boundary == irp) {
                return ptr::null_mut();
            }
            if mode != 1 || {
                let t = (*ctx(irp, 0)).addr() as u64;
                t != 0 && p.is_some_and(|filter| t <= filter.now)
            } {
                return irp;
            }
            e = (*e).Flink;
        }
        ptr::null_mut()
    }
}
unsafe extern "C" fn canceled(csq: PIO_CSQ, irp: PIRP) {
    // SAFETY: IO manager removed the IRP; callback only schedules deferred work.
    unsafe {
        let q = csq.cast::<Queue>();
        ((*q).cancel)((*q).cancel_context, irp);
        release_irp(q);
    }
}
unsafe fn flight_queue(csq: PIO_CSQ) -> *mut Queue {
    // SAFETY: csq points to the flight_csq field of a live Queue.
    unsafe {
        csq.cast::<u8>()
            .sub(mem::offset_of!(Queue, flight_csq))
            .cast()
    }
}
unsafe extern "C" fn flight_acquire(csq: PIO_CSQ, old: PKIRQL) {
    // SAFETY: IO manager calls with a live flight CSQ.
    unsafe {
        let q = flight_queue(csq);
        *old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
    }
}
unsafe extern "C" fn flight_release(csq: PIO_CSQ, old: KIRQL) {
    // SAFETY: matches the IO manager's flight acquire.
    unsafe {
        let q = flight_queue(csq);
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
    }
}
unsafe extern "C" fn flight_insert(csq: PIO_CSQ, irp: PIRP, _: PVOID) -> NTSTATUS {
    // SAFETY: IO manager holds the queue lock and owns the insertion IRP.
    unsafe {
        let q = flight_queue(csq);
        if !accepts_publication((*q).stopped) {
            return CANCELLED;
        }
        let head = ptr::addr_of_mut!((*q).flight);
        let hint = (*ctx(irp, 1)).addr();
        let mut e = (*head).Flink;
        while e != head {
            if (*ctx(irp_of(e), 1)).addr() == hint {
                return INVALID;
            }
            e = (*e).Flink;
        }
        if !retain_irp(q) {
            return NO_MEMORY;
        }
        link_tail(head, entry(irp));
        0
    }
}
unsafe extern "C" fn flight_remove(csq: PIO_CSQ, irp: PIRP) {
    // SAFETY: IO manager holds the flight CSQ lock and the IRP is linked.
    unsafe {
        let q = flight_queue(csq);
        unlink(entry(irp));
        KeSetEvent(ptr::addr_of_mut!((*q).removal_progress), 0, 0);
    }
}
unsafe extern "C" fn flight_peek(csq: PIO_CSQ, prior: PIRP, context: PVOID) -> PIRP {
    // SAFETY: IO manager holds the queue lock; the peek context is live.
    unsafe {
        let q = flight_queue(csq);
        let p = &*context.cast::<Peek>();
        if p.mode == 2 {
            if !(*q).stopped {
                return ptr::null_mut();
            }
        } else if (*q).stopped {
            return ptr::null_mut();
        }
        let head = ptr::addr_of_mut!((*q).flight);
        let mut e = if prior.is_null() {
            (*head).Flink
        } else {
            (*entry(prior)).Flink
        };
        while e != head {
            let irp = irp_of(e);
            if p.mode == 2 || (p.mode == 0 && (*ctx(irp, 1)).addr() as u64 == p.hint) {
                return irp;
            }
            e = (*e).Flink;
        }
        ptr::null_mut()
    }
}
unsafe extern "C" fn flight_canceled(csq: PIO_CSQ, irp: PIRP) {
    // SAFETY: IO manager removed the IRP; callback schedules deferred work.
    unsafe {
        let q = flight_queue(csq);
        ((*q).cancel)((*q).cancel_context, irp);
        release_irp(q);
    }
}
unsafe fn retry_queue(csq: PIO_CSQ) -> *mut Queue {
    // SAFETY: csq is the retry_csq field of a live Queue.
    unsafe {
        csq.cast::<u8>()
            .sub(mem::offset_of!(Queue, retry_csq))
            .cast()
    }
}
unsafe extern "C" fn retry_acquire(csq: PIO_CSQ, old: PKIRQL) {
    // SAFETY: IO manager calls with a live retry CSQ.
    unsafe {
        let q = retry_queue(csq);
        *old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
    }
}
unsafe extern "C" fn retry_release(csq: PIO_CSQ, old: KIRQL) {
    // SAFETY: matches IO manager's retry acquire.
    unsafe {
        let q = retry_queue(csq);
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
    }
}
unsafe extern "C" fn retry_insert(csq: PIO_CSQ, irp: PIRP, _: PVOID) -> NTSTATUS {
    // SAFETY: IO manager holds the queue lock and owns the insertion IRP.
    unsafe {
        let q = retry_queue(csq);
        if !accepts_publication((*q).stopped) {
            return CANCELLED;
        }
        if !retain_irp(q) {
            return NO_MEMORY;
        }
        link_tail(ptr::addr_of_mut!((*q).retry), entry(irp));
        0
    }
}
unsafe extern "C" fn retry_remove(csq: PIO_CSQ, irp: PIRP) {
    // SAFETY: IO manager holds the queue lock and the IRP is linked.
    unsafe {
        let q = retry_queue(csq);
        unlink(entry(irp));
        KeSetEvent(ptr::addr_of_mut!((*q).removal_progress), 0, 0);
    }
}
unsafe extern "C" fn retry_peek(csq: PIO_CSQ, prior: PIRP, context: PVOID) -> PIRP {
    // SAFETY: IO manager holds the queue lock; peek context is live.
    unsafe {
        let q = retry_queue(csq);
        let p = &*context.cast::<Peek>();
        if p.mode == 2 {
            if !(*q).stopped {
                return ptr::null_mut();
            }
        } else if (*q).stopped {
            return ptr::null_mut();
        }
        let head = ptr::addr_of_mut!((*q).retry);
        let mut e = if prior.is_null() {
            (*head).Flink
        } else {
            (*entry(prior)).Flink
        };
        while e != head {
            let irp = irp_of(e);
            if p.mode == 0 && p.boundary == irp {
                return ptr::null_mut();
            }
            if p.mode == 0 || p.mode == 2 {
                return irp;
            }
            e = (*e).Flink;
        }
        ptr::null_mut()
    }
}
unsafe extern "C" fn retry_canceled(csq: PIO_CSQ, irp: PIRP) {
    // SAFETY: IO manager removed the IRP; callback schedules deferred work.
    unsafe {
        let q = retry_queue(csq);
        ((*q).cancel)((*q).cancel_context, irp);
        release_irp(q);
    }
}
/// Initialize pinned nonpaged storage before publication.
/// # Safety
/// `q` is writable, aligned, nonpaged, unique storage. `cancel` and its context
/// stay live until every CSQ callback has finished; it may run at DISPATCH_LEVEL.
pub unsafe fn initialize(
    q: *mut Queue,
    capacity: u32,
    cancel: CancelCallback,
    context: PVOID,
) -> NTSTATUS {
    // SAFETY: storage and callback lifetime are guaranteed by the caller.
    unsafe {
        if q.is_null() || capacity == 0 {
            return INVALID;
        }
        ptr::write_bytes(q, 0, 1);
        (*q).capacity = capacity;
        (*q).cancel = cancel;
        (*q).cancel_context = context;
        let pending = ptr::addr_of_mut!((*q).pending);
        (*pending).Flink = pending;
        (*pending).Blink = pending;
        let flight = ptr::addr_of_mut!((*q).flight);
        (*flight).Flink = flight;
        (*flight).Blink = flight;
        let retry = ptr::addr_of_mut!((*q).retry);
        (*retry).Flink = retry;
        (*retry).Blink = retry;
        // Stop must wake every blocked dispatcher. Pending removal resets
        // this event under the same spin lock when work runs out.
        KeInitializeEvent(
            ptr::addr_of_mut!((*q).event),
            _EVENT_TYPE_NotificationEvent,
            0,
        );
        KeInitializeEvent(
            ptr::addr_of_mut!((*q).dispatch_join),
            _EVENT_TYPE_NotificationEvent,
            1,
        );
        KeInitializeEvent(
            ptr::addr_of_mut!((*q).callbacks_join),
            _EVENT_TYPE_NotificationEvent,
            1,
        );
        KeInitializeEvent(
            ptr::addr_of_mut!((*q).removal_progress),
            _EVENT_TYPE_NotificationEvent,
            0,
        );
        let status = IoCsqInitializeEx(
            ptr::addr_of_mut!((*q).csq),
            Some(insert),
            Some(remove),
            Some(peek),
            Some(acquire),
            Some(release),
            Some(canceled),
        );
        if status < 0 {
            return status;
        }
        let status = IoCsqInitializeEx(
            ptr::addr_of_mut!((*q).flight_csq),
            Some(flight_insert),
            Some(flight_remove),
            Some(flight_peek),
            Some(flight_acquire),
            Some(flight_release),
            Some(flight_canceled),
        );
        if status < 0 {
            return status;
        }
        IoCsqInitializeEx(
            ptr::addr_of_mut!((*q).retry_csq),
            Some(retry_insert),
            Some(retry_remove),
            Some(retry_peek),
            Some(retry_acquire),
            Some(retry_release),
            Some(retry_canceled),
        )
    }
}
/// Insert a marked-pending IRP. A successful call transfers ownership even if
/// cancellation completes it before return. Zero expiration means no timeout.
/// # Safety
/// Queue is live; IRP is valid, marked pending and exclusively owned; context
/// slots 0, 1, 3 and its overlay list are reserved until removal.
pub unsafe fn post(q: *mut Queue, irp: PIRP, expiration: u64, best_effort: bool) -> NTSTATUS {
    // SAFETY: caller provides an unpublished, exclusive IRP and a live CSQ.
    unsafe {
        if q.is_null() || irp.is_null() {
            return INVALID;
        }
        if !begin_dispatch(q) {
            return CANCELLED;
        }
        *ctx(irp, 0) = ptr::without_provenance_mut(expiration as usize);
        *ctx(irp, 1) = ptr::null_mut();
        let result = IoCsqInsertIrpEx(
            ptr::addr_of_mut!((*q).csq),
            irp,
            ptr::null_mut(),
            if best_effort {
                ptr::without_provenance_mut(1)
            } else {
                ptr::null_mut()
            },
        );
        end_dispatch(q);
        result
    }
}
/// A dispatcher must begin before removing work; end once it cannot publish.
/// # Safety
/// Queue is initialized and remains live until the matching `end_dispatch`.
pub unsafe fn begin_dispatch(q: *mut Queue) -> bool {
    // SAFETY: queue is live and its lock protects stopped and dispatcher count.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
        let ok = !(*q).stopped && (*q).dispatchers < u32::MAX;
        if ok {
            (*q).dispatchers += 1;
            KeClearEvent(ptr::addr_of_mut!((*q).dispatch_join));
        }
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
        ok
    }
}
/// # Safety
/// Caller previously began one dispatcher and finished all its queue operations.
pub unsafe fn end_dispatch(q: *mut Queue) {
    // SAFETY: caller owns one dispatcher count; lock protects its update.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
        (*q).dispatchers -= 1;
        if (*q).dispatchers == 0 {
            KeSetEvent(ptr::addr_of_mut!((*q).dispatch_join), 0, 0);
            if (*q).stopped {
                KeSetEvent(ptr::addr_of_mut!((*q).event), 1, 0);
            }
        }
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
    }
}
/// Remove one pending IRP, or null if stopped, empty or the boundary is reached.
/// # Safety
/// Caller holds a dispatcher count and assumes ownership of any returned IRP.
pub unsafe fn next_pending(q: *mut Queue, boundary: PIRP) -> PIRP {
    // SAFETY: CSQ owns pending IRPs and atomically detaches the selected item.
    unsafe {
        let mut p = Peek {
            mode: 0,
            boundary,
            now: 0,
            hint: 0,
        };
        let irp = IoCsqRemoveNextIrp(ptr::addr_of_mut!((*q).csq), ptr::addr_of_mut!(p).cast());
        if !irp.is_null() {
            release_irp(q);
        }
        if irp.is_null() {
            let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
            signal(q);
            KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
        }
        irp
    }
}
/// Publish a detached pending IRP as in-flight without installing a cancel
/// routine. Once sent to the filesystem its side effects must be observed,
/// even when its originating process cancels or exits. A stopped queue or
/// duplicate hint returns false and leaves ownership with the caller.
/// # Safety
/// Caller holds a dispatcher count and exclusively owns `irp`; hint is nonzero
/// and must be unique over the lifetime of delayed responses.
pub unsafe fn start_flight(q: *mut Queue, irp: PIRP, hint: u64) -> bool {
    // SAFETY: the dispatcher owns the IRP and queue lock protects the list.
    unsafe {
        if hint == 0 {
            return false;
        }
        *ctx(irp, 1) = ptr::without_provenance_mut(hint as usize);
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
        let status = flight_insert(ptr::addr_of_mut!((*q).flight_csq), irp, ptr::null_mut());
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
        status >= 0
    }
}
/// Remove a processing request under the queue lock. Only pending IRPs
/// are registered with the I/O cancel manager.
unsafe fn take_flight(q: *mut Queue, p: *mut Peek) -> PIRP {
    // SAFETY: queue and filter are live; flight callbacks require this lock.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
        let csq = ptr::addr_of_mut!((*q).flight_csq);
        let irp = flight_peek(csq, ptr::null_mut(), p.cast());
        if !irp.is_null() {
            flight_remove(csq, irp);
        }
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
        if !irp.is_null() {
            release_irp(q);
        }
        irp
    }
}
/// Detach an in-flight response by hint. Completion is done by the caller after return.
/// # Safety
/// Caller holds a dispatcher count and assumes ownership of a nonnull returned IRP.
pub unsafe fn finish_flight(q: *mut Queue, hint: u64) -> PIRP {
    // SAFETY: lock serializes lookup and removal; caller receives exclusive ownership.
    unsafe {
        if hint == 0 {
            return ptr::null_mut();
        }
        let mut p = Peek {
            mode: 0,
            boundary: ptr::null_mut(),
            now: 0,
            hint,
        };
        take_flight(q, ptr::addr_of_mut!(p))
    }
}
/// Queue an owned processing IRP for a completion retry. This phase, like
/// in-flight processing, is non-cancelable until response or shutdown.
/// # Safety
/// Caller holds a dispatcher count and exclusively owns the detached IRP.
pub unsafe fn defer_retry(q: *mut Queue, irp: PIRP) -> NTSTATUS {
    // SAFETY: the caller transfers its detached IRP to the initialized CSQ.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
        let status = retry_insert(ptr::addr_of_mut!((*q).retry_csq), irp, ptr::null_mut());
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
        status
    }
}
unsafe fn take_retry(q: *mut Queue, p: *mut Peek) -> PIRP {
    // SAFETY: queue and filter are live; retry callbacks require this lock.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
        let csq = ptr::addr_of_mut!((*q).retry_csq);
        let irp = retry_peek(csq, ptr::null_mut(), p.cast());
        if !irp.is_null() {
            retry_remove(csq, irp);
        }
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
        if !irp.is_null() {
            release_irp(q);
        }
        irp
    }
}
/// Detach the next retry unless it is the boundary IRP.
/// # Safety
/// Caller holds a dispatcher count and owns any nonnull returned IRP.
pub unsafe fn next_retry(q: *mut Queue, boundary: PIRP) -> PIRP {
    // SAFETY: CSQ atomically removes the selected IRP under the queue lock.
    unsafe {
        let mut p = Peek {
            mode: 0,
            boundary,
            now: 0,
            hint: 0,
        };
        take_retry(q, ptr::addr_of_mut!(p))
    }
}
/// Atomically stop new work and wake all waiters. Existing dispatchers must join.
/// # Safety
/// Queue and event remain alive until cancellation and dispatchers have joined.
pub unsafe fn stop(q: *mut Queue) {
    // SAFETY: live queue and lock protect stopped state and event transition.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
        (*q).stopped = true;
        signal(q);
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
    }
}
/// Detach one expired pending IRP. Caller completes it after return.
/// # Safety
/// Caller holds a dispatcher count and owns any returned IRP.
pub unsafe fn expire(q: *mut Queue, now: u64) -> PIRP {
    // SAFETY: CSQ callback applies expiry while holding the pending lock.
    unsafe {
        let mut p = Peek {
            mode: 1,
            boundary: ptr::null_mut(),
            now,
            hint: 0,
        };
        let irp = IoCsqRemoveNextIrp(ptr::addr_of_mut!((*q).csq), ptr::addr_of_mut!(p).cast());
        if !irp.is_null() {
            release_irp(q);
            return irp;
        }
        ptr::null_mut()
    }
}
/// Drain after stop, including while dispatchers still finish detached IRPs.
/// Stop prevents all new publication; each list removal is atomic against its
/// ordinary dispatcher and cancellation paths. Repeat after dispatchers join.
/// # Safety
/// Caller keeps the stopped queue alive. A returned IRP transfers exclusive
/// ownership and must be completed outside the queue lock.
pub unsafe fn drain_one(q: *mut Queue) -> PIRP {
    // SAFETY: stopped checks and list removals are performed under queue locks.
    unsafe {
        let mut p = Peek {
            mode: 2,
            boundary: ptr::null_mut(),
            now: 0,
            hint: 0,
        };
        let irp = IoCsqRemoveNextIrp(ptr::addr_of_mut!((*q).csq), ptr::addr_of_mut!(p).cast());
        if !irp.is_null() {
            release_irp(q);
            return irp;
        }
        let irp = take_flight(q, ptr::addr_of_mut!(p));
        if !irp.is_null() {
            return irp;
        }
        take_retry(q, ptr::addr_of_mut!(p))
    }
}

/// Wait for all queue dispatchers, including concurrent post operations, after
/// `stop`. This does not drain queued IRPs. Call at PASSIVE_LEVEL without locks.
/// # Safety
/// Caller owns the queue lifetime, has stopped new external queue users, and
/// keeps it pinned through the wait. No dispatcher waits on this shutdown thread.
pub unsafe fn join_dispatchers(q: *mut Queue) -> NTSTATUS {
    // SAFETY: caller holds queue lifetime and waits at PASSIVE_LEVEL.
    unsafe {
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
        let stopped = (*q).stopped;
        KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
        if !stopped {
            return INVALID;
        }
        KeWaitForSingleObject(
            ptr::addr_of_mut!((*q).dispatch_join).cast(),
            _KWAIT_REASON_Executive,
            0,
            0,
            ptr::null_mut(),
        )
    }
}
/// Wait for every CSQ cancellation callback to return after stop, dispatcher
/// join, and draining. Cancellation callbacks that schedule separate work must
/// provide their own work-item join before that work's context is released.
/// # Safety
/// Caller drained until `drain_one` returned null, queue is stopped, dispatcher join completed,
/// caller runs at PASSIVE_LEVEL and keeps the queue pinned through the wait.
pub unsafe fn join_cancellations(q: *mut Queue) -> NTSTATUS {
    // SAFETY: caller drained queue and protects object for the blocking wait.
    unsafe {
        loop {
            let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*q).lock));
            let p = ptr::addr_of_mut!((*q).pending);
            let f = ptr::addr_of_mut!((*q).flight);
            let r = ptr::addr_of_mut!((*q).retry);
            if !(*q).stopped || (*q).dispatchers != 0 {
                KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
                return INVALID;
            }
            let empty = (*p).Flink == p && (*f).Flink == f && (*r).Flink == r;
            if !empty {
                KeClearEvent(ptr::addr_of_mut!((*q).removal_progress));
            }
            KeReleaseSpinLock(ptr::addr_of_mut!((*q).lock), old);
            if empty {
                break;
            }
            let status = KeWaitForSingleObject(
                ptr::addr_of_mut!((*q).removal_progress).cast(),
                _KWAIT_REASON_Executive,
                0,
                0,
                ptr::null_mut(),
            );
            if status < 0 {
                return status;
            }
        }
        KeWaitForSingleObject(
            ptr::addr_of_mut!((*q).callbacks_join).cast(),
            _KWAIT_REASON_Executive,
            0,
            0,
            ptr::null_mut(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn processing_and_retry_irps_survive_cancel_and_expiration_until_drain() {
        // SAFETY: this fixture initializes only fields read by the peek/list
        // helpers; no WDK synchronization or cancellation callbacks run.
        unsafe {
            let mut storage = mem::MaybeUninit::<Queue>::uninit();
            let q = storage.as_mut_ptr();
            ptr::addr_of_mut!((*q).stopped).write(false);
            ptr::addr_of_mut!((*q).dispatchers).write(0);
            let flight = ptr::addr_of_mut!((*q).flight);
            (*flight).Flink = flight;
            (*flight).Blink = flight;
            let retry = ptr::addr_of_mut!((*q).retry);
            (*retry).Flink = retry;
            (*retry).Blink = retry;
            let mut in_flight: IRP = mem::zeroed();
            let mut retried: IRP = mem::zeroed();
            in_flight.Cancel = 1;
            retried.Cancel = 1;
            *ctx(&mut in_flight, 0) = ptr::without_provenance_mut(5);
            *ctx(&mut in_flight, 1) = ptr::without_provenance_mut(42);
            *ctx(&mut retried, 0) = ptr::without_provenance_mut(5);
            link_tail(flight, entry(&mut in_flight));
            link_tail(retry, entry(&mut retried));
            let mut p = Peek {
                mode: 1,
                boundary: ptr::null_mut(),
                now: 10,
                hint: 42,
            };
            assert!(
                flight_peek(
                    ptr::addr_of_mut!((*q).flight_csq),
                    ptr::null_mut(),
                    ptr::addr_of_mut!(p).cast()
                )
                .is_null()
            );
            assert!(
                retry_peek(
                    ptr::addr_of_mut!((*q).retry_csq),
                    ptr::null_mut(),
                    ptr::addr_of_mut!(p).cast()
                )
                .is_null()
            );
            p.mode = 0;
            assert!(
                flight_peek(
                    ptr::addr_of_mut!((*q).flight_csq),
                    ptr::null_mut(),
                    ptr::addr_of_mut!(p).cast()
                ) == ptr::addr_of_mut!(in_flight)
            );
            assert!(
                retry_peek(
                    ptr::addr_of_mut!((*q).retry_csq),
                    ptr::null_mut(),
                    ptr::addr_of_mut!(p).cast()
                ) == ptr::addr_of_mut!(retried)
            );
            (*q).stopped = true;
            (*q).dispatchers = 1;
            p.mode = 2;
            assert!(
                flight_peek(
                    ptr::addr_of_mut!((*q).flight_csq),
                    ptr::null_mut(),
                    ptr::addr_of_mut!(p).cast()
                ) == ptr::addr_of_mut!(in_flight)
            );
            assert!(
                retry_peek(
                    ptr::addr_of_mut!((*q).retry_csq),
                    ptr::null_mut(),
                    ptr::addr_of_mut!(p).cast()
                ) == ptr::addr_of_mut!(retried)
            );
            // An active dispatcher cannot publish new work after stop, but
            // already-linked work is available to drain before that joins.
            assert!(!accepts_publication((*q).stopped));
        }
    }
}
