//! Windows cache manager path for a validated, locked file.
use crate::{dispatch, wdk::*};
use core::ptr;
use winfsp_driver::status::*;

const MORE_PROCESSING: NTSTATUS = 0xc0000016u32 as i32;
#[repr(C)]
struct Wait {
    event: KEVENT,
    status: NTSTATUS,
}

unsafe extern "C" fn sent(_: PDEVICE_OBJECT, irp: PIRP, ctx: PVOID) -> NTSTATUS {
    // SAFETY: the sending thread holds this nonpageable stack frame
    // until the signal. No access to the event or IRP after signaling.
    unsafe {
        let wait = ctx.cast::<Wait>();
        (*wait).status = (*irp).IoStatus.__bindgen_anon_1.Status;
        IoFreeIrp(irp);
        KeSetEvent(ptr::addr_of_mut!((*wait).event), 1, 0);
        MORE_PROCESSING
    }
}
unsafe fn prepare(irp: PIRP, file: PFILE_OBJECT, size: *mut i64, ctx: PVOID) {
    // SAFETY: newly allocated IRP with at least one remaining stack location.
    unsafe {
        let next = dispatch::stack(irp).sub(1);
        (*irp).RequestorMode = 0;
        (*irp).AssociatedIrp.SystemBuffer = size.cast();
        (*next).MajorFunction = 6;
        (*next).FileObject = file;
        (*next).Parameters.SetFile.FileInformationClass =
            _FILE_INFORMATION_CLASS_FileEndOfFileInformation;
        (*next).Parameters.SetFile.Length = 8;
        (*next).Context = ctx;
        (*next).CompletionRoutine = Some(sent);
        (*next).Control = (SL_INVOKE_ON_CANCEL | SL_INVOKE_ON_SUCCESS | SL_INVOKE_ON_ERROR) as u8;
    }
}
/// # Safety
/// The volume device and target file are referenced and remain live until
/// return. Called at PASSIVE_LEVEL with a legal blocking top-level context.
pub unsafe fn set_end(device: PDEVICE_OBJECT, file: PFILE_OBJECT, end: u64) -> Result<(), Status> {
    let mut size = i64::try_from(end).map_err(|_| INVALID_PARAMETER)?;
    // SAFETY: retained stack storage is safe during a nonalertable KernelMode wait.
    unsafe {
        if (*device).StackSize < 1 {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let irp = IoAllocateIrp((*device).StackSize, 0);
        if irp.is_null() {
            return Err(INSUFFICIENT_RESOURCES);
        }
        let mut wait: Wait = core::mem::zeroed();
        wait.status = INTERNAL_ERROR.0 as i32;
        KeInitializeEvent(&mut wait.event, _EVENT_TYPE_NotificationEvent, 0);
        let context = ptr::addr_of_mut!(wait);
        prepare(irp, file, &mut size, context.cast());
        let status = IofCallDriver(device, irp);
        if status == PENDING.0 as i32 {
            KeWaitForSingleObject(
                context.cast(),
                _KWAIT_REASON_Executive,
                0,
                0,
                ptr::null_mut(),
            );
        }
        if wait.status < 0 {
            Err(Status(wait.status as u32))
        } else {
            Ok(())
        }
    }
}

#[cfg(not(test))]
pub use native::*;
#[cfg(not(test))]
mod native {
    use super::*;
    use crate::{memory, resources, seh::guarded};
    use winfsp_driver::{
        buffer::Access,
        transfer::{Operation, Transfer},
    };

    #[derive(Debug, PartialEq, Eq)]
    pub enum Outcome {
        Done(usize),
        DeferWrite,
        Retry,
    }

    /// # Safety
    /// The caller holds the main grant (exclusive for writes), has completed
    /// oplock and byte lock checks and validates the file and cache policy.
    /// On retry the caller must retain the IRP and release the grant.
    pub unsafe fn cached(
        device: PDEVICE_OBJECT,
        irp: PIRP,
        t: Transfer,
        wait: bool,
        retrying: bool,
    ) -> Result<Outcome, Status> {
        // SAFETY: the grant pins the common FCB and protects its size fields.
        unsafe {
            let sp = dispatch::stack(irp);
            let file = (*sp).FileObject;
            let header = (*file).FsContext.cast::<FSRTL_COMMON_FCB_HEADER>();
            let size = u64::try_from((*header).FileSize.QuadPart).map_err(|_| INTERNAL_ERROR)?;
            let range = t.cached_range(size)?;
            if range.end > size && !wait {
                return Ok(Outcome::Retry);
            }
            let mut offset = LARGE_INTEGER {
                QuadPart: range.start as i64,
            };
            let len = (range.end - range.start) as u32;
            let write = t.op == Operation::Write;
            let mdl = (*sp).MinorFunction & 2 != 0;
            if !mdl {
                memory::lock(irp, len, if write { Access::Read } else { Access::Write })?;
            }
            if (*file).PrivateCacheMap.is_null() {
                let mut sizes = CC_FILE_SIZES {
                    AllocationSize: (*header).AllocationSize,
                    FileSize: (*header).FileSize,
                    ValidDataLength: LARGE_INTEGER { QuadPart: i64::MAX },
                };
                // Cc retains the callback vector through cache teardown.
                guarded::CcInitializeCacheMap(
                    file,
                    &mut sizes,
                    0,
                    ptr::addr_of!(CALLBACKS).cast_mut(),
                    header.cast(),
                )?;
            }
            if write {
                if CcCanIWrite(file, len, wait as u8, retrying as u8) == 0 {
                    return Ok(Outcome::DeferWrite);
                }
                if range.end > size {
                    set_end(device, file, range.end)?;
                }
                let sections = (*file).SectionObjectPointer;
                if sections.is_null() {
                    return Err(INTERNAL_ERROR);
                }
                let map = (*sections).SharedCacheMap;
                if map.is_null() {
                    return Err(INSUFFICIENT_RESOURCES);
                }
                // WDK CcGetFileSizePointer points to LARGE_INTEGER slot one.
                if (*map.cast::<LARGE_INTEGER>().add(1)).QuadPart < range.end as i64 {
                    return Err(INTERNAL_ERROR);
                }
            }
            let io = ptr::addr_of_mut!((*irp).IoStatus);
            (*io).Information = 0;
            (*io).__bindgen_anon_1.Status = 0;
            if mdl {
                let chain = ptr::addr_of_mut!((*irp).MdlAddress);
                if write {
                    guarded::CcPrepareMdlWrite(file, &mut offset, len, chain, io)?;
                } else {
                    guarded::CcMdlRead(file, &mut offset, len, chain, io)?;
                }
            } else {
                let buffer = memory::system((*irp).MdlAddress, len)?;
                if write {
                    if guarded::CcCopyWrite(file, &mut offset, len, wait as u8, buffer)? == 0 {
                        return Ok(Outcome::Retry);
                    }
                    (*io).Information = len.into();
                } else if guarded::CcCopyRead(file, &mut offset, len, wait as u8, buffer, io)? == 0
                {
                    return Ok(Outcome::Retry);
                }
            }
            let result = Status((*io).__bindgen_anon_1.Status as u32);
            if result == PENDING {
                return Ok(Outcome::Retry);
            }
            if !result.success() {
                return Err(result);
            }
            let bytes = (*io).Information;
            if bytes > len as u64 {
                return Err(INTERNAL_ERROR);
            }
            if (*file).Flags & FO_SYNCHRONOUS_IO != 0 {
                (*file).CurrentByteOffset.QuadPart = if write {
                    range.end
                } else {
                    range.start + bytes
                } as i64;
            }
            if write {
                (*file).Flags |= FO_FILE_MODIFIED;
            }
            Ok(Outcome::Done(bytes as usize))
        }
    }
    static CALLBACKS: CACHE_MANAGER_CALLBACKS = resources::CACHE_CALLBACKS;
}
