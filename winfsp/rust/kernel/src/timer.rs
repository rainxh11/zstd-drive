//! Periodic queue expiration with an explicit unload barrier.
use crate::{queue, wdk::*};
use core::{
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

pub type ExpiredCallback = unsafe extern "C" fn(context: PVOID, irp: PIRP);
#[repr(C)]
pub struct QueueTimer {
    timer: KTIMER,
    dpc: KDPC,
    queue: *mut queue::Queue,
    callback: ExpiredCallback,
    context: PVOID,
    provider_work: PIO_WORKITEM,
    provider_device: PDEVICE_OBJECT,
    provider_enabled: AtomicBool,
    work_lock: KSPIN_LOCK,
    work_done: KEVENT,
    work_active: bool,
}
fn relative_due(period_ms: u32) -> Option<i64> {
    if period_ms == 0 || period_ms > i32::MAX as u32 {
        return None;
    }
    Some(-i64::from(period_ms) * 10_000)
}
unsafe extern "C" fn tick(_: PKDPC, context: PVOID, _: PVOID, _: PVOID) {
    // SAFETY: timer storage stays pinned until cancel plus DPC flush; callback
    // and queue are live at DISPATCH_LEVEL. The dispatcher gate covers all
    // removals and caller-owned expiration completion.
    unsafe {
        let timer = context.cast::<QueueTimer>();
        let q = (*timer).queue;
        if !queue::begin_dispatch(q) {
            return;
        }
        let mut counter = 0u64;
        let now = KeQueryInterruptTimePrecise(&mut counter);
        loop {
            let irp = queue::expire(q, now);
            if irp.is_null() {
                break;
            }
            ((*timer).callback)((*timer).context, irp);
        }
        queue::end_dispatch(q);
        if (*timer).provider_enabled.load(Ordering::Acquire) {
            let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*timer).work_lock));
            if (*timer).provider_enabled.load(Ordering::Relaxed) && !(*timer).work_active {
                (*timer).work_active = true;
                KeClearEvent(ptr::addr_of_mut!((*timer).work_done));
                IoQueueWorkItem(
                    (*timer).provider_work,
                    Some(provider_worker),
                    _WORK_QUEUE_TYPE_DelayedWorkQueue,
                    timer.cast(),
                );
            }
            KeReleaseSpinLock(ptr::addr_of_mut!((*timer).work_lock), old);
        }
    }
}
#[cfg(not(test))]
unsafe extern "C" fn provider_worker(_: PDEVICE_OBJECT, context: PVOID) {
    // SAFETY: the preallocated work item and volume remain live until stop joins
    // this callback. Provider code executes at PASSIVE_LEVEL with no timer lock.
    unsafe {
        let timer = context.cast::<QueueTimer>();
        let volume = (*timer).context.cast::<crate::volume::Volume>();
        let mut counter = 0;
        let now = KeQueryInterruptTimePrecise(&mut counter);
        crate::fsext::expire((*timer).provider_device, &(*volume).params, now);
        let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*timer).work_lock));
        (*timer).work_active = false;
        KeSetEvent(ptr::addr_of_mut!((*timer).work_done), 0, 0);
        KeReleaseSpinLock(ptr::addr_of_mut!((*timer).work_lock), old);
    }
}
#[cfg(test)]
unsafe extern "C" fn provider_worker(_: PDEVICE_OBJECT, _: PVOID) {}
/// Initialize and start a periodic timer. Expiration values passed to queue::post
/// are absolute interrupt time in 100-nanosecond units; zero means no expiry.
/// # Safety
/// Caller owns pinned nonpaged storage, queue and callback context through stop.
/// Callback must be nonblocking and safe at DISPATCH_LEVEL. Call at PASSIVE_LEVEL.
pub unsafe fn start(
    timer: *mut QueueTimer,
    q: *mut queue::Queue,
    period_ms: u32,
    callback: ExpiredCallback,
    context: PVOID,
) -> NTSTATUS {
    // SAFETY: caller guarantees live pinned storage and valid callback lifetime.
    unsafe {
        let Some(due) = relative_due(period_ms) else {
            return 0xc000000du32 as i32;
        };
        if timer.is_null() || q.is_null() || context.is_null() {
            return 0xc000000du32 as i32;
        }
        ptr::write_bytes(timer, 0, 1);
        (*timer).queue = q;
        (*timer).callback = callback;
        (*timer).context = context;
        KeInitializeEvent(
            ptr::addr_of_mut!((*timer).work_done),
            _EVENT_TYPE_NotificationEvent,
            1,
        );
        #[cfg(not(test))]
        {
            let volume = context.cast::<crate::volume::Volume>();
            if crate::fsext::enabled(&(*volume).params) {
                let device = (*volume).pair.assume_init_ref().volume;
                if device.is_null() {
                    return 0xc000000du32 as i32;
                }
                let work = IoAllocateWorkItem(device);
                if work.is_null() {
                    return 0xc000009au32 as i32;
                }
                (*timer).provider_device = device;
                (*timer).provider_work = work;
            }
        }
        KeInitializeTimer(ptr::addr_of_mut!((*timer).timer));
        KeInitializeDpc(ptr::addr_of_mut!((*timer).dpc), Some(tick), timer.cast());
        let due = LARGE_INTEGER { QuadPart: due };
        KeSetTimerEx(
            ptr::addr_of_mut!((*timer).timer),
            due,
            period_ms as i32,
            ptr::addr_of_mut!((*timer).dpc),
        );
        0
    }
}
/// Enable provider expiration only after its volume device and provider have
/// been initialized and published. Disabled providers remain inactive.
/// # Safety
/// Timer is initialized and not stopping; provider/device remain live until stop.
pub unsafe fn activate_provider(timer: *mut QueueTimer) {
    // SAFETY: caller serializes activation against stop and owns timer lifetime.
    unsafe {
        if !(*timer).provider_work.is_null() {
            (*timer).provider_enabled.store(true, Ordering::Release);
        }
    }
}
/// Cancel periodic timer and wait for any running or queued DPC before freeing.
/// This is a system-wide DPC flush and must be used only during teardown.
/// # Safety
/// Timer was started, no concurrent start/stop exists, and the caller is at
/// PASSIVE_LEVEL without locks needed by DPCs. Callback-scheduled work must be
/// joined separately by its owner.
pub unsafe fn stop(timer: *mut QueueTimer) {
    // SAFETY: timer is live and caller provides a passive-level teardown barrier.
    unsafe {
        (*timer).provider_enabled.store(false, Ordering::Release);
        KeCancelTimer(ptr::addr_of_mut!((*timer).timer));
        KeFlushQueuedDpcs();
        loop {
            let old = KeAcquireSpinLockRaiseToDpc(ptr::addr_of_mut!((*timer).work_lock));
            let busy = (*timer).work_active;
            KeReleaseSpinLock(ptr::addr_of_mut!((*timer).work_lock), old);
            if !busy {
                break;
            }
            KeWaitForSingleObject(
                ptr::addr_of_mut!((*timer).work_done).cast(),
                _KWAIT_REASON_Executive,
                0,
                0,
                ptr::null_mut(),
            );
        }
        if !(*timer).provider_work.is_null() {
            IoFreeWorkItem((*timer).provider_work);
            (*timer).provider_work = ptr::null_mut();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::relative_due;
    #[test]
    fn interval_is_relative_and_checked() {
        assert_eq!(relative_due(0), None);
        assert_eq!(relative_due(1), Some(-10_000));
        assert_eq!(relative_due(i32::MAX as u32), Some(-21_474_836_470_000));
        assert_eq!(relative_due(i32::MAX as u32 + 1), None);
    }
}
