//! WDK IRP overlay access. Never hold a reference across publication or completion.
use crate::wdk::*;
use core::{mem::offset_of, ptr};
// NTKERNELAPI PVOID is dllimport data. Bindgen emits an ordinary extern
// static, whose address lld aliases to the IAT slot. Read the exported
// variable through the slot, otherwise comparisons use its *address*.
unsafe extern "C" {
    #[link_name = "__imp_MmSystemRangeStart"]
    static SYSTEM_RANGE: *const PVOID;
}
pub(crate) fn system_range() -> usize {
    // SAFETY: the loader binds this immutable kernel global before entry.
    unsafe { (*SYSTEM_RANGE).addr() }
}
const _: () = assert!(
    offset_of!(
        IRP,
        Tail.Overlay.__bindgen_anon_1.__bindgen_anon_1.DriverContext
    ) == 120
);

/// # Safety
/// The IRP and its current stack must be live.
pub unsafe fn stack(irp: PIRP) -> PIO_STACK_LOCATION {
    // SAFETY: the current stack belongs to this dispatch.
    unsafe {
        (*irp)
            .Tail
            .Overlay
            .__bindgen_anon_2
            .__bindgen_anon_1
            .CurrentStackLocation
    }
}
pub(crate) unsafe fn slot(irp: PIRP) -> *mut PVOID {
    // SAFETY: only computes the address in a valid driver-owned packet.
    unsafe {
        ptr::addr_of_mut!(
            (*irp)
                .Tail
                .Overlay
                .__bindgen_anon_1
                .__bindgen_anon_1
                .DriverContext[2]
        )
    }
}
macro_rules! flags {
    ($get:ident,$set:ident,$shift:expr) => {
        /// # Safety
        /// The initialized slot must be live without concurrent writes.
        pub unsafe fn $get(irp: PIRP) -> u8 {
            // SAFETY: caller guarantees initialized slot.
            unsafe { ((slot(irp).read().addr() >> $shift) & 3) as u8 }
        }
        /// # Safety
        /// Caller must exclusively own the initialized slot.
        pub unsafe fn $set(irp: PIRP, value: u8) {
            // SAFETY: update only the selected tag bits.
            unsafe {
                let p = slot(irp);
                p.write(
                    p.read()
                        .map_addr(|v| (v & !(3 << $shift)) | (((value & 3) as usize) << $shift)),
                );
            }
        }
    };
}
flags!(top_flags, set_top_flags, 2);
flags!(local_flags, set_local_flags, 0);
use core::{mem::MaybeUninit, ptr::NonNull};
use winfsp_driver::{
    irp::{Context, Header, Locks, Node, Parent, READ, WRITE},
    status::Status,
};

/// Dispatch entry, after MUP forwarding. Never call from an internal retry.
/// # Safety
/// The caller owns the current IRP and its dispatch slot. A real parent is
/// the live kernel thread's top-level IRP. Its stack, if valid, and both
/// file objects must be pinned for this call. The first word of a matching
/// FsContext is the node type. Non-transfer requests have initialized tags.
pub unsafe fn enter_packet(irp: PIRP, top: PIRP, system_range: usize) {
    // SAFETY: only read file/parent data after the matching WDK checks.
    unsafe {
        let current = stack(irp);
        let major = (*current).MajorFunction;
        let cell = slot(irp);
        if matches!(major, READ | WRITE) {
            // A reused IRP can even be its own parent. Clear first, before
            // any possible parent access. No Rust reference crosses callbacks.
            cell.write(ptr::null_mut());
        }
        if top.is_null() {
            return;
        }
        let parent = if let Some(marker) = Parent::marker(top.addr()) {
            marker
        } else if top.addr() < system_range || top == irp {
            Parent::Unrelated
        } else {
            let file = (*current).FileObject;
            let ctx = if file.is_null() {
                ptr::null_mut()
            } else {
                (*file).FsContext
            };
            let kind = (*top).Type;
            let count = (*top).StackCount;
            let location = (*top).CurrentLocation;
            if kind != IO_TYPE_IRP as i16 || location <= 0 || location > count || ctx.is_null() {
                return;
            }
            let outer = stack(top);
            if outer.is_null() {
                return;
            }
            let file2 = (*outer).FileObject;
            if file2.is_null() || (*file2).FsContext != ctx {
                return;
            }
            let node = Node {
                address: NonNull::new_unchecked(ctx.cast()),
                kind: ctx.cast::<i16>().read_unaligned(),
            };
            Parent::classify(
                top.addr(),
                system_range,
                Some(node),
                || Header {
                    kind,
                    current: location,
                    count,
                },
                || NonNull::new((*file2).FsContext.cast()),
                || {
                    (
                        Locks::from_bits(local_flags(top)).unwrap(),
                        Locks::from_bits(top_flags(top)).unwrap(),
                    )
                },
            )
        };
        if matches!(major, READ | WRITE) {
            Context::dispatch(major, &mut *cell.cast::<MaybeUninit<*mut ()>>(), parent);
        } else {
            let flags = match parent {
                Parent::Unrelated => return,
                Parent::Marker(locks) => locks,
                Parent::SameNode { held, inherited } => held.union(inherited),
            };
            set_top_flags(irp, flags.bits());
        }
    }
}

/// Returns only a top-level packet installed by our current dispatch.
/// # Safety
/// Use only on the dispatch thread before its IRP has been handed off.
pub(crate) unsafe fn owned_top() -> PIRP {
    // SAFETY: the comparison does not dereference the thread's top-level value.
    let top = unsafe { IoGetTopLevelIrp() };
    if crate::ownership::matches(top) {
        top
    } else {
        ptr::null_mut()
    }
}

/// Critical region tied to this thread. Does not retain ownership of an IRP.
pub struct DispatchScope {
    previous: PIRP,
    registration: Option<crate::ownership::Registration>,
}
impl DispatchScope {
    /// Restore the original packet for completion without clearing its tags.
    /// # Safety
    /// The packet has left the CSQ and remains owned until the guard drops.
    pub unsafe fn resume(irp: PIRP) -> Self {
        // SAFETY: thread-local state is paired with Drop.
        unsafe {
            KeEnterCriticalRegion();
            let previous = IoGetTopLevelIrp();
            let registration = Some(crate::ownership::Registration::push(irp));
            IoSetTopLevelIrp(irp);
            Self {
                previous,
                registration,
            }
        }
    }
    /// # Safety
    /// Enter on the receiving thread at IRQL <= APC_LEVEL. The supplied
    /// IRP is a fresh dispatch satisfying enter_packet's contract.
    pub unsafe fn enter(irp: PIRP) -> Self {
        // SAFETY: current top-level state is thread-local. The guard cannot be sent.
        unsafe {
            let previous = IoGetTopLevelIrp();
            KeEnterCriticalRegion();
            let parent = if Parent::marker(previous.addr()).is_some() {
                previous
            } else {
                owned_top()
            };
            enter_packet(irp, parent, system_range());
            let registration = Some(crate::ownership::Registration::push(irp));
            IoSetTopLevelIrp(irp);
            Self {
                previous,
                registration,
            }
        }
    }
}
impl Drop for DispatchScope {
    fn drop(&mut self) {
        // SAFETY: a single matching leave on the entering thread.
        unsafe {
            IoSetTopLevelIrp(self.previous);
            drop(self.registration.take());
            KeLeaveCriticalRegion();
        }
    }
}

/// # Safety
/// The caller owns final completion. All finalizers and mappings have
/// already run. No code may access the packet after this call.
pub unsafe fn complete(irp: PIRP, status: Status, information: usize) -> NTSTATUS {
    // SAFETY: IRP is live until IofCompleteRequest consumes it.
    unsafe {
        (*irp).IoStatus.__bindgen_anon_1.Status = status.0 as NTSTATUS;
        (*irp).IoStatus.Information = status.information(information) as u64;
        #[cfg(all(not(test), feature = "trace"))]
        crate::trace::packet(irp, Some(status));
        IofCompleteRequest(irp, IO_NETWORK_INCREMENT as i8);
    }
    status.0 as NTSTATUS
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patched_entry_on_real_wdk_layout() {
        // SAFETY: local WDK records contain nullable raw pointers, numeric
        // fields and unions. No OS calls or IRP completion in this test.
        unsafe {
            let mut irp: IRP = core::mem::zeroed();
            let mut outer: IRP = core::mem::zeroed();
            let mut sp: IO_STACK_LOCATION = core::mem::zeroed();
            let mut os: IO_STACK_LOCATION = core::mem::zeroed();
            let mut file: FILE_OBJECT = core::mem::zeroed();
            let mut kind: i16 = 0x425a;
            file.FsContext = ptr::addr_of_mut!(kind).cast();
            sp.FileObject = &mut file;
            os.FileObject = &mut file;
            outer.Type = IO_TYPE_IRP as i16;
            outer.CurrentLocation = 1;
            outer.StackCount = 1;
            outer
                .Tail
                .Overlay
                .__bindgen_anon_2
                .__bindgen_anon_1
                .CurrentStackLocation = &mut os;
            irp.Tail
                .Overlay
                .__bindgen_anon_2
                .__bindgen_anon_1
                .CurrentStackLocation = &mut sp;
            let current = ptr::addr_of_mut!(irp);
            for major in [READ, WRITE] {
                (*stack(current)).MajorFunction = major;
                for old in 0..16 {
                    for parent in 0..16 {
                        let slots = ptr::addr_of_mut!(
                            (*current)
                                .Tail
                                .Overlay
                                .__bindgen_anon_1
                                .__bindgen_anon_1
                                .DriverContext
                        );
                        slots.write([
                            0x111usize as PVOID,
                            0x222usize as PVOID,
                            (0x10000 + old) as PVOID,
                            0x333usize as PVOID,
                        ]);
                        slot(&mut outer).write((0x10000 + parent) as PVOID);
                        enter_packet(current, &mut outer, 0x10000);
                        let inherited = (parent & 3) | (parent >> 2);
                        assert_eq!(
                            slots.read().map(|p| p.addr()),
                            [0x111, 0x222, inherited << 2, 0x333]
                        );
                    }
                }
                slot(current).write(0xdeadbeefusize as PVOID);
                enter_packet(current, current, 0x10000);
                assert!(slot(current).read().is_null());
                enter_packet(current, 4usize as PIRP, 0x10000);
                assert_eq!(top_flags(current), 1);
                enter_packet(current, 2usize as PIRP, 0x10000);
                assert_eq!(top_flags(current), 3);
                enter_packet(current, ptr::null_mut(), 0x10000);
                assert!(slot(current).read().is_null());
            }
        }
    }
}
