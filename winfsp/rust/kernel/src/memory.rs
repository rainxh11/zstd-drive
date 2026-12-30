//! Locked caller buffers and dispatcher mappings (util, read, write, psbuffer).
use crate::wdk::*;
use winfsp_driver::status::{INSUFFICIENT_RESOURCES, INVALID_PARAMETER, Status};
use winfsp_driver::transfer::{Buffer, Operation, Transfer};

fn check_mdl(count: u32, offset: u32, len: u32) -> Result<(), Status> {
    if offset > 4095 || len == 0 || count < len {
        Err(INVALID_PARAMETER)
    } else {
        Ok(())
    }
}
// Never expose unrelated bytes on the first or last page. Use a private
// process copy for partial pages instead of splicing the PFN array.
fn direct(t: &Transfer, count: u32, offset: u32) -> bool {
    t.buffer() == Buffer::ReadOnlyMapping && offset == 0 && count == t.length && count & 4095 == 0
}
fn existing(flags: i16) -> bool {
    const MDL_MAPPED_TO_SYSTEM_VA: i16 = 1;
    const MDL_SOURCE_IS_NONPAGED_POOL: i16 = 4;
    flags & (MDL_MAPPED_TO_SYSTEM_VA | MDL_SOURCE_IS_NONPAGED_POOL) != 0
}
fn valid_address(p: PVOID) -> Result<PVOID, Status> {
    if p.is_null() {
        Err(INSUFFICIENT_RESOURCES)
    } else {
        Ok(p)
    }
}
#[cfg(not(test))]
pub use native::*;
#[cfg(not(test))]
mod native {
    use super::*;
    use crate::seh::{self, guarded};
    use core::{mem::MaybeUninit, num::NonZeroU64, ptr};
    use winfsp_driver::buffer::{Access, Fault};
    const NORMAL: u32 = 16;
    const NO_EXECUTE: u32 = 0x40000000;
    const NO_WRITE: u32 = 0x80000000;
    const CURRENT: HANDLE = usize::MAX as HANDLE;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 4;

    fn fault(status: Status) -> Status {
        // SAFETY: pure classification of an NTSTATUS value.
        let expected = unsafe { FsRtlIsNtstatusExpected(status.0 as i32) != 0 };
        Fault { status, expected }.buffer_status()
    }
    /// Probe in the original requestor's context. Once published, the I/O
    /// manager owns unlocking and disposal at IRP completion.
    /// # Safety
    /// Own a live IRP and its buffer at IRQL <= APC_LEVEL. Access must
    /// match the actual data direction (a read writes into the buffer).
    pub unsafe fn lock(irp: PIRP, length: u32, access: Access) -> Result<(), Status> {
        // SAFETY: exclusive access until attachment, including exception cleanup.
        unsafe {
            if length == 0 || !(*irp).MdlAddress.is_null() {
                return Ok(());
            }
            let op = match access {
                Access::Read => _LOCK_OPERATION_IoReadAccess,
                Access::Write => _LOCK_OPERATION_IoWriteAccess,
            };
            let mdl = IoAllocateMdl((*irp).UserBuffer, length, 0, 0, ptr::null_mut());
            if mdl.is_null() {
                return Err(INSUFFICIENT_RESOURCES);
            }
            if let Err(status) = guarded::MmProbeAndLockPages(mdl, (*irp).RequestorMode, op) {
                IoFreeMdl(mdl);
                return Err(fault(status));
            }
            (*irp).MdlAddress = mdl;
            Ok(())
        }
    }
    /// # Safety
    /// Hold a locked MDL with exclusive mapping access through the last use
    /// of the returned address. The mapping follows the MDL's lifetime.
    pub unsafe fn system(mdl: PMDL, len: u32) -> Result<PVOID, Status> {
        if mdl.is_null() {
            return Err(INVALID_PARAMETER);
        }
        // SAFETY: the descriptor is locked. Use an existing VA where required.
        unsafe {
            check_mdl((*mdl).ByteCount, (*mdl).ByteOffset, len)?;
            if existing((*mdl).MdlFlags) {
                return valid_address((*mdl).MappedSystemVa);
            }
            valid_address(guarded::MmMapLockedPagesSpecifyCache(
                mdl,
                0,
                _MEMORY_CACHING_TYPE_MmCached,
                ptr::null_mut(),
                0,
                NORMAL | NO_EXECUTE,
            )?)
        }
    }
    enum Backing {
        Private,
        ReadOnly(PMDL),
    }
    #[must_use]
    pub struct Mapping {
        process: PEPROCESS,
        address: PVOID,
        backing: Backing,
        destination: PVOID,
        length: u32,
    }
    impl Mapping {
        /// Allocate a private dispatcher buffer for directory records.
        /// # Safety
        /// At PASSIVE_LEVEL, retain writable resident destination storage
        /// for length bytes through the last copy. Drop at PASSIVE_LEVEL.
        pub unsafe fn scratch(destination: PVOID, length: u32) -> Result<Self, Status> {
            if length == 0 || destination.is_null() {
                return Err(INVALID_PARAMETER);
            }
            let mut address = ptr::null_mut();
            let mut size = length as u64;
            // SAFETY: current process, caller retained private destination.
            unsafe {
                let status = ZwAllocateVirtualMemory(
                    CURRENT,
                    &mut address,
                    0,
                    &mut size,
                    MEM_COMMIT,
                    PAGE_READWRITE,
                );
                if status < 0 {
                    return Err(Status(status as u32));
                }
                let process = IoGetCurrentProcess();
                ObfReferenceObject(process.cast());
                Ok(Self {
                    process,
                    address,
                    backing: Backing::Private,
                    destination,
                    length,
                })
            }
        }
        /// # Safety
        /// Run at PASSIVE_LEVEL in the dispatcher process. Hold the IRP,
        /// pages and their access rights until this mapping is dropped.
        /// Completion and cancellation must also dispose of it at PASSIVE_LEVEL.
        pub unsafe fn prepare(irp: PIRP, t: &Transfer) -> Result<Self, Status> {
            // SAFETY: the dispatcher has ownership of the request and its locked pages.
            unsafe {
                let mdl = (*irp).MdlAddress;
                if mdl.is_null() {
                    return Err(INVALID_PARAMETER);
                }
                check_mdl((*mdl).ByteCount, (*mdl).ByteOffset, t.length)?;
                let process = IoGetCurrentProcess();
                let mut address = ptr::null_mut();
                let mut destination = ptr::null_mut();
                let backing = if direct(t, (*mdl).ByteCount, (*mdl).ByteOffset) {
                    address = valid_address(guarded::MmMapLockedPagesSpecifyCache(
                        mdl,
                        1,
                        _MEMORY_CACHING_TYPE_MmCached,
                        ptr::null_mut(),
                        0,
                        NORMAL | NO_WRITE,
                    )?)?;
                    Backing::ReadOnly(mdl)
                } else {
                    destination = system(mdl, t.length)?;
                    let mut size = t.length as u64;
                    let status = ZwAllocateVirtualMemory(
                        CURRENT,
                        &mut address,
                        0,
                        &mut size,
                        MEM_COMMIT,
                        PAGE_READWRITE,
                    );
                    if status < 0 {
                        return Err(Status(status as u32));
                    }
                    Backing::Private
                };
                ObfReferenceObject(process.cast());
                let mapping = Self {
                    process,
                    address,
                    backing,
                    destination,
                    length: t.length,
                };
                if t.op == Operation::Write && matches!(mapping.backing, Backing::Private) {
                    seh::copy(address, destination, t.length as usize).map_err(fault)?;
                }
                Ok(mapping)
            }
        }
        pub fn address(&self) -> Result<NonZeroU64, Status> {
            NonZeroU64::new(self.address.addr() as u64).ok_or(INSUFFICIENT_RESOURCES)
        }
        /// # Safety
        /// The caller validated this read reply against the dequeued request.
        /// No other access to the destination until the copy finishes.
        pub unsafe fn copy_back(&self, bytes: u32) -> Result<(), Status> {
            if bytes > self.length || self.destination.is_null() {
                return Err(INVALID_PARAMETER);
            }
            // SAFETY: the mapping holds a process reference and the IRP remains live.
            unsafe {
                if IoGetCurrentProcess() != self.process {
                    return Err(INVALID_PARAMETER);
                }
                seh::copy(self.destination, self.address, bytes as usize).map_err(fault)
            }
        }
    }
    impl Drop for Mapping {
        fn drop(&mut self) {
            // SAFETY: the reference outlives attachment. The APC state stays
            // at one address. Do no further work while attached.
            unsafe {
                let attach = IoGetCurrentProcess() != self.process;
                let mut state = MaybeUninit::uninit();
                if attach {
                    KeStackAttachProcess(self.process.cast(), state.as_mut_ptr());
                }
                match self.backing {
                    Backing::Private => {
                        let mut size = 0;
                        ZwFreeVirtualMemory(CURRENT, &mut self.address, &mut size, MEM_RELEASE);
                    }
                    Backing::ReadOnly(mdl) => MmUnmapLockedPages(self.address, mdl),
                }
                if attach {
                    KeUnstackDetachProcess(state.as_mut_ptr());
                }
                ObfDereferenceObject(self.process.cast());
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_edges_and_mdl_bounds() {
        assert!(existing(1));
        assert!(existing(4));
        assert!(!existing(2));
        assert_eq!(
            valid_address(core::ptr::null_mut()),
            Err(INSUFFICIENT_RESOURCES)
        );
        assert!(check_mdl(17, 4095, 17).is_ok());
        for args in [(16, 0, 17), (17, 4096, 17), (17, 0, 0)] {
            assert_eq!(check_mdl(args.0, args.1, args.2), Err(INVALID_PARAMETER));
        }
        for op in [Operation::Read, Operation::Write] {
            for length in [4096, 65536, 65537, 69632, 131072] {
                let t = Transfer {
                    op,
                    offset: 0,
                    length,
                    key: 0,
                    flags: 0,
                };
                for offset in 0..4096 {
                    assert_eq!(
                        direct(&t, length, offset),
                        op == Operation::Write && offset == 0 && matches!(length, 69632 | 131072)
                    );
                    assert!(!direct(&t, length + 1, offset));
                }
            }
        }
    }
}
/// Capture EA/security bytes in the requestor's context. The I/O manager
/// owns any attached pool allocation and copies output on completion.
/// # Safety
/// Own this IRP at PASSIVE_LEVEL. The caller has checked the length against
/// the active stack member and whether the transfer is input or output.
#[cfg(not(test))]
pub unsafe fn capture(irp: PIRP, length: u32, input: bool) -> Result<(), Status> {
    use crate::seh::{self, guarded};
    const TAG: u32 = u32::from_le_bytes(*b"FspB");
    // SAFETY: the IRP is exclusively owned until publication of all flags.
    unsafe {
        if length == 0 || !(*irp).AssociatedIrp.SystemBuffer.is_null() {
            return Ok(());
        }
        let user = (*irp).UserBuffer;
        if user.is_null() {
            return Err(winfsp_driver::buffer::INVALID_USER_BUFFER);
        }
        if (*irp).RequestorMode == 0 && user.addr() >= crate::dispatch::system_range() {
            (*irp).AssociatedIrp.SystemBuffer = user;
            return Ok(());
        }
        if (*irp).RequestorMode != 0 {
            let result = if input {
                guarded::ProbeForRead(user, length.into(), 1)
            } else {
                guarded::ProbeForWrite(user, length.into(), 1)
            };
            result.map_err(|_| winfsp_driver::buffer::INVALID_USER_BUFFER)?;
        }
        let p = valid_address(ExAllocatePool2(0x40, length.into(), TAG))?;
        if input && seh::copy(p, user, length as usize).is_err() {
            ExFreePoolWithTag(p, TAG);
            return Err(winfsp_driver::buffer::INVALID_USER_BUFFER);
        }
        (*irp).AssociatedIrp.SystemBuffer = p;
        (*irp).Flags |= IRP_BUFFERED_IO | IRP_DEALLOCATE_BUFFER;
        if !input {
            (*irp).Flags |= IRP_INPUT_OPERATION;
        }
        Ok(())
    }
}
