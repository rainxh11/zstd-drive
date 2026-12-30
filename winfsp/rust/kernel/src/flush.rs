//! Whole-volume flush through the WinFsp transaction channel.
use crate::{transport, wdk::*};
use core::num::NonZeroU64;
use winfsp_driver::{
    status::*,
    wire::{self, Reply},
};

struct VolumeFlush {
    kernel_status: Status,
}
// SAFETY: no pointer or lock is retained by this state; transport owns the IRP
// and a volume rundown reference through its completion.
unsafe impl transport::Operation for VolumeFlush {
    unsafe fn encode(
        &mut self,
        _: PIRP,
        hint: NonZeroU64,
        out: &mut [u8],
    ) -> Result<usize, Status> {
        let record = wire::Request::flush(hint, None);
        let target = out.get_mut(..wire::REQUEST).ok_or(BUFFER_TOO_SMALL)?;
        target.copy_from_slice(&record.0);
        Ok(wire::REQUEST)
    }
    unsafe fn finish(&mut self, _: PIRP, reply: Result<&Reply<'_>, Status>) -> (Status, usize) {
        match reply {
            Ok(r) if r.kind == 11 => (r.status.flush(self.kernel_status), 0),
            Ok(_) => (INTERNAL_ERROR, 0),
            Err(error) => (error, 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volume_request_has_no_file_contexts_and_merges_statuses() {
        use crate::transport::Operation;
        let mut op = VolumeFlush {
            kernel_status: Status(0xc0000185),
        };
        let mut out = [0u8; wire::REQUEST];
        // SAFETY: this encoder never accesses its IRP argument.
        let encoded = unsafe { op.encode(core::ptr::null_mut(), NonZeroU64::MIN, &mut out) };
        assert_eq!(encoded, Ok(wire::REQUEST));
        assert_eq!(&out[16..32], &[0; 16]);
        let mut raw = [0u8; wire::RESPONSE];
        raw[2..4].copy_from_slice(&(wire::RESPONSE as u16).to_le_bytes());
        raw[4..8].copy_from_slice(&11u32.to_le_bytes());
        raw[8..16].copy_from_slice(&1u64.to_le_bytes());
        let (reply, _) = Reply::consume(&raw).unwrap();
        // SAFETY: the completion never dereferences the IRP pointer.
        let completed = unsafe { op.finish(core::ptr::null_mut(), Ok(&reply)) };
        assert_eq!(completed, (Status(0xc0000185), 0));
    }
}

/// Flush each referenced open file's cache and then post the volume-wide
/// user-mode flush. The first cache failure is retained until the response.
///
/// # Safety
/// Volume, queue, device and IRP are live; caller holds volume rundown and an
/// exclusive IRP dispatch slot. Runs at PASSIVE_LEVEL inside a dispatch scope.
#[cfg(not(test))]
pub unsafe fn volume(
    v: *mut crate::volume::Volume,
    device: PDEVICE_OBJECT,
    irp: PIRP,
) -> Result<(Status, usize), Status> {
    if v.is_null() || device.is_null() || irp.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: caller pins the volume and its initialized table at PASSIVE_LEVEL.
    let nodes = unsafe { crate::resources::snapshot_open_nodes((*v).files.as_mut_ptr()) }?;
    struct Top(PIRP);
    impl Drop for Top {
        fn drop(&mut self) {
            // SAFETY: restores the current thread's prior top-level IRP.
            unsafe { IoSetTopLevelIrp(self.0) }
        }
    }
    // SAFETY: the current thread owns its top-level IRP slot.
    let previous = unsafe {
        let prior = IoGetTopLevelIrp();
        IoSetTopLevelIrp(core::ptr::null_mut());
        prior
    };
    let top = Top(previous);
    let mut kernel_status = SUCCESS;
    for &node in nodes.as_slice().iter().rev() {
        // SAFETY: snapshot holds a node reference until after this loop.
        unsafe {
            if (*node).is_directory {
                continue;
            }
            let owner = node.cast::<crate::file::OwnedFileNode>();
            let mut io: IO_STATUS_BLOCK = core::mem::zeroed();
            let status = match crate::seh::guarded::CcFlushCache(
                core::ptr::addr_of_mut!((*owner).sections),
                core::ptr::null_mut(),
                0,
                &mut io,
            ) {
                Ok(()) => Status(io.__bindgen_anon_1.Status as u32),
                Err(error) => error,
            };
            if kernel_status.success() && !status.success() {
                kernel_status = status;
            }
        }
    }
    drop(top);
    drop(nodes);
    // SAFETY: caller retains the volume during this monotonic time query.
    let expiry = unsafe {
        let mut stamp = 0;
        KeQueryInterruptTimePrecise(&mut stamp)
            .saturating_add((*v).params.timeout_ms() as u64 * 10_000)
    };
    let op = VolumeFlush { kernel_status };
    // SAFETY: caller supplies an initialized queue and exclusively owned IRP.
    unsafe { transport::post(device, (*v).queue.as_mut_ptr(), irp, op, expiry, false) }
        .map_err(|(status, _)| status)?;
    Ok((PENDING, 0))
}
