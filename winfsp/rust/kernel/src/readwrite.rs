//! WDK read and write packet decoding and I/O completion.
use crate::wdk::*;
use core::ptr;
use winfsp_driver::{
    status::*,
    transfer::{Effects, Operation, Route, Transfer},
};

// A section fault may ask for a whole page past EOF. Never let a file
// system return more bytes than the size Mm saw when creating the section.
pub(crate) fn section_read(t: &mut Transfer, file_size: i64) -> Result<(), Status> {
    if t.op != Operation::Read {
        return Err(INVALID_PARAMETER);
    }
    let size = u64::try_from(file_size).map_err(|_| INTERNAL_ERROR)?;
    let range = t.cached_range(size)?;
    t.length = (range.end - range.start) as u32;
    Ok(())
}

#[test]
fn section_reads_stop_at_advertised_eof() {
    let mut t = Transfer {
        op: Operation::Read,
        length: 4096,
        offset: 8192,
        flags: IRP_PAGING_IO,
        key: 0,
    };
    assert_eq!(section_read(&mut t, -1), Err(INTERNAL_ERROR));
    assert_eq!(section_read(&mut t, 8192), Err(END_OF_FILE));
    assert_eq!(section_read(&mut t, 8193), Ok(()));
    assert_eq!(t.length, 1);
    t.length = 4096;
    t.offset = i64::MAX as u64 - 4096;
    assert_eq!(section_read(&mut t, i64::MAX), Ok(()));
    assert_eq!(t.length, 4096);
}

/// # Safety
/// Supply the current stack location of an exclusively owned read/write IRP.
/// The file validation and directory classification must precede this call.
pub unsafe fn decode(
    irp: PIRP,
    sp: PIO_STACK_LOCATION,
    directory: bool,
) -> Result<(Transfer, Route), Status> {
    // SAFETY: inspect only the union member selected by the major code.
    unsafe {
        let file = (*sp).FileObject;
        if file.is_null() || (*file).FsContext.is_null() {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let (op, length, key, offset) = match (*sp).MajorFunction {
            3 => {
                let p = (*sp).Parameters.Read;
                (Operation::Read, p.Length, p.Key, p.ByteOffset.QuadPart)
            }
            4 => {
                let p = (*sp).Parameters.Write;
                (Operation::Write, p.Length, p.Key, p.ByteOffset.QuadPart)
            }
            _ => return Err(INVALID_DEVICE_REQUEST),
        };
        let t = Transfer {
            op,
            length,
            key,
            offset: offset as u64,
            flags: (*irp).Flags,
        };
        let route = t.route(true, directory, (*sp).MinorFunction, (*file).Flags)?;
        Ok((t, route))
    }
}

unsafe fn apply(file: PFILE_OBJECT, effects: Effects) -> Result<usize, Status> {
    // SAFETY: the synchronous caller owns the file offset and modification state.
    unsafe {
        if let Some(offset) = effects.current_offset {
            (*file).CurrentByteOffset.QuadPart =
                i64::try_from(offset).map_err(|_| INTERNAL_ERROR)?;
        }
        if effects.modified {
            (*file).Flags |= FO_FILE_MODIFIED;
        }
    }
    Ok(effects.bytes as usize)
}

#[cfg(not(test))]
pub use native::*;
#[cfg(not(test))]
mod native {
    use super::*;
    use crate::{
        dispatch, memory, queue,
        resources::{self, FULL, NativeDescriptor, NativeFileNode},
        seh::guarded,
        transport,
    };
    use core::num::NonZeroU64;
    use winfsp_driver::{buffer::Access, ops::FileInfo, wire::Reply};

    /// Complete an MDL chain once, including the CcMdlWriteAbort failure path.
    /// # Safety
    /// Caller has validated the matching file/MDL chain and acquired its resources.
    pub unsafe fn complete_mdl(irp: PIRP, file: PFILE_OBJECT, t: Transfer) -> Result<(), Status> {
        // SAFETY: transfer exclusive ownership from the IRP to Cc.
        unsafe {
            let chain = ptr::replace(ptr::addr_of_mut!((*irp).MdlAddress), ptr::null_mut());
            if chain.is_null() {
                return Err(INVALID_PARAMETER);
            }
            match t.op {
                Operation::Read => guarded::CcMdlReadComplete(file, chain),
                Operation::Write => {
                    let mut offset = LARGE_INTEGER {
                        QuadPart: t.offset as i64,
                    };
                    let result = guarded::CcMdlWriteComplete(file, &mut offset, chain);
                    if result.is_err() {
                        let _ = guarded::CcMdlWriteAbort(file, chain);
                    }
                    result
                }
            }
        }
    }

    /// Update metadata and issue size notifications under the exclusive grant.
    pub type WriteUpdate = unsafe fn(PFILE_OBJECT, FileInfo) -> Result<(), Status>;
    struct Direct {
        t: Transfer,
        file: PFILE_OBJECT,
        node: *mut NativeFileNode,
        contexts: (u64, u64),
        mapping: Option<memory::Mapping>,
        update: WriteUpdate,
    }
    impl Direct {
        unsafe fn done(&mut self, irp: PIRP, reply: &Reply<'_>) -> Result<usize, Status> {
            // SAFETY: file, descriptor and MDL are pinned by this IRP.
            unsafe {
                let top = dispatch::top_flags(irp) == 0;
                let synchronous = (*self.file).Flags & FO_SYNCHRONOUS_IO != 0;
                let effects = self.t.complete(reply, top, synchronous)?;
                match self.t.op {
                    Operation::Read => self
                        .mapping
                        .as_ref()
                        .ok_or(INTERNAL_ERROR)?
                        .copy_back(effects.bytes)?,
                    Operation::Write if top => {
                        let info = reply.response(Operation::Write as u32)?.file_info(24)?;
                        (self.update)(self.file, info)?;
                    }
                    Operation::Write => {}
                }
                apply(self.file, effects)
            }
        }
    }
    // SAFETY: all requests have a preallocated cancellation worker, locked
    // pages and a transferred resource grant released by finish on every path.
    unsafe impl transport::Operation for Direct {
        unsafe fn encode(
            &mut self,
            irp: PIRP,
            hint: NonZeroU64,
            out: &mut [u8],
        ) -> Result<usize, Status> {
            // SAFETY: dequeued by the dispatcher, before exposing the request.
            let mapping = unsafe { memory::Mapping::prepare(irp, &self.t) }?;
            let req = self
                .t
                .encode(hint, self.contexts.0, self.contexts.1, mapping.address()?)?;
            out.get_mut(..req.0.len())
                .ok_or(BUFFER_TOO_SMALL)?
                .copy_from_slice(&req.0);
            self.mapping = Some(mapping);
            Ok(req.0.len())
        }
        unsafe fn finish(
            &mut self,
            irp: PIRP,
            result: Result<&Reply<'_>, Status>,
        ) -> (Status, usize) {
            // SAFETY: resume scope installed the original IRP and lock tags.
            unsafe {
                let result = result.and_then(|r| self.done(irp, r));
                drop(self.mapping.take());
                resources::release_owner(self.node, FULL, irp.cast());
                match result {
                    Ok(n) => (SUCCESS, n),
                    Err(s) => (s, 0),
                }
            }
        }
    }
    /// Submit an uncached transfer after oplock checks, byte-range lock
    /// checks and any required flush. Consumes the full grant on all exits.
    /// # Safety
    /// At PASSIVE_LEVEL with current top IRP, valid native contexts and the
    /// full grant. The initial requestor's pages must be accessible or locked.
    pub unsafe fn post_direct(
        device: PDEVICE_OBJECT,
        q: *mut queue::Queue,
        irp: PIRP,
        t: Transfer,
        expiration: u64,
        update: WriteUpdate,
    ) -> Status {
        // SAFETY: caller owns file and full grant until transfer to the queue.
        unsafe {
            let file = (*dispatch::stack(irp)).FileObject;
            let node = (*file).FsContext.cast::<NativeFileNode>();
            let desc = (*file).FsContext2.cast::<NativeDescriptor>();
            let access = if t.op == Operation::Read {
                Access::Write
            } else {
                Access::Read
            };
            if let Err(status) = memory::lock(irp, t.length, access) {
                resources::release(node, FULL);
                return status;
            }
            let state = Direct {
                t,
                file,
                node,
                contexts: ((*desc).user_context, (*desc).user_context2),
                mapping: None,
                update,
            };
            resources::set_owner(node, FULL, irp.cast());
            match transport::post(device, q, irp, state, expiration, false) {
                Ok(()) => PENDING,
                Err((status, _)) => {
                    resources::release_owner(node, FULL, irp.cast());
                    status
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decode_wdk_packets_and_preserve_special_offsets() {
        // SAFETY: WDK packet layouts support zero initialization. Every
        // accessed field is initialized and no kernel API is invoked.
        unsafe {
            let mut irp: IRP = core::mem::zeroed();
            let mut stack: IO_STACK_LOCATION = core::mem::zeroed();
            let mut file: FILE_OBJECT = core::mem::zeroed();
            stack.FileObject = &mut file;
            file.FsContext = ptr::dangling_mut::<u8>().cast();
            file.Flags = FO_SYNCHRONOUS_IO;
            stack.MajorFunction = 4;
            stack.Parameters.Write.ByteOffset.QuadPart = -1;
            stack.Parameters.Write.Length = 65536;
            stack.Parameters.Write.Key = 91;
            let (t, r) = decode(&mut irp, &mut stack, false).unwrap();
            assert_eq!(
                (t.op, t.offset, t.length, t.key, r),
                (Operation::Write, u64::MAX, 65536, 91, Route::Direct)
            );
            irp.Flags = IRP_PAGING_IO;
            assert_eq!(
                decode(&mut irp, &mut stack, false).unwrap_err(),
                INVALID_PARAMETER
            );
            stack.MajorFunction = 3;
            stack.Parameters.Read.ByteOffset.QuadPart = 8192;
            assert_eq!(decode(&mut irp, &mut stack, false).unwrap().0.offset, 8192);
            let e = Effects {
                bytes: 4,
                current_offset: Some(8196),
                modified: true,
                new_size: None,
            };
            assert_eq!(apply(&mut file, e), Ok(4));
            assert_eq!(file.CurrentByteOffset.QuadPart, 8196);
            assert_ne!(file.Flags & FO_FILE_MODIFIED, 0);
        }
    }
}
