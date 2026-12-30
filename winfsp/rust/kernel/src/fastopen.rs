//! Optional cached FastIoQueryOpen with Windows access checking.
#[cfg(not(test))]
use crate::devices;
use crate::{resources, wdk::*};
use core::ptr;
use winfsp_driver::{ops, status::*};
const TAG: u32 = u32::from_le_bytes(*b"fSsW");
const NONPAGED: u64 = 0x40;

/// Owned by a file node and protected by its main resource.
#[repr(C)]
pub struct SecurityCache {
    data: *mut u8,
    len: u32,
    expires: u64,
}

/// Replace a node's cached self-relative descriptor. Allocation failure or
/// invalid data invalidates the prior descriptor so stale access is never used.
///
/// # Safety
/// The node is an OwnedFileNode, live and held under its main resource
/// exclusively. The descriptor bytes are resident and the caller is at
/// PASSIVE_LEVEL. `expires` is absolute interrupt time in 100ns units.
pub unsafe fn set_security(
    node: *mut resources::NativeFileNode,
    descriptor: &[u8],
    expires: u64,
) -> Result<(), Status> {
    if node.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: caller owns the node exclusively and its buffer is resident.
    unsafe {
        if expires == 0 || descriptor.is_empty() {
            invalidate_security(node);
            return Ok(());
        }
        if descriptor.len() > u32::MAX as usize
            || ops::validate_security_descriptor(descriptor).is_err()
        {
            invalidate_security(node);
            return Err(INVALID_PARAMETER);
        }
        let p = ExAllocatePool2(NONPAGED, descriptor.len() as u64, TAG).cast::<u8>();
        if p.is_null() {
            invalidate_security(node);
            return Err(INSUFFICIENT_RESOURCES);
        }
        ptr::copy_nonoverlapping(descriptor.as_ptr(), p, descriptor.len());
        if RtlValidRelativeSecurityDescriptor(p.cast(), descriptor.len() as u32, 0) == 0 {
            ExFreePoolWithTag(p.cast(), TAG);
            invalidate_security(node);
            return Err(INVALID_PARAMETER);
        }
        let cache = ptr::addr_of_mut!((*node.cast::<crate::file::OwnedFileNode>()).security_cache);
        let old = (*cache).data;
        (*cache).data = p;
        (*cache).len = descriptor.len() as u32;
        (*cache).expires = expires;
        if !old.is_null() {
            ExFreePoolWithTag(old.cast(), TAG);
        }
        Ok(())
    }
}
/// Invalidate and release the cached descriptor.
///
/// # Safety
/// Node is an OwnedFileNode and either its main resource is held exclusively
/// or it is in final teardown with all readers drained. Call at PASSIVE_LEVEL.
pub unsafe fn invalidate_security(node: *mut resources::NativeFileNode) {
    if node.is_null() {
        return;
    }
    // SAFETY: caller excludes readers and owns the cache allocation.
    unsafe {
        let cache = ptr::addr_of_mut!((*node.cast::<crate::file::OwnedFileNode>()).security_cache);
        let p = (*cache).data;
        (*cache).data = ptr::null_mut();
        (*cache).len = 0;
        (*cache).expires = 0;
        if !p.is_null() {
            ExFreePoolWithTag(p.cast(), TAG);
        }
    }
}
fn permitted_request(user: bool, desired: u32, traverse: bool) -> bool {
    !user || desired == FILE_READ_ATTRIBUTES && traverse
}

/// Attempt the optional WinFsp FastIoQueryOpen path. Returns FALSE on every
/// cache miss, access denial, unsupported shape or copy fault so the I/O
/// manager can issue the normal create; TRUE means output and IoStatus were set.
///
/// # Safety
/// Called at PASSIVE_LEVEL with the live WDK QueryOpen IRP, current stack,
/// volume device and writable result buffer. The I/O manager owns and locks
/// the captured access state's subject context for this callback.
#[cfg(not(test))]
pub unsafe fn query_open(
    irp: PIRP,
    info: PFILE_NETWORK_OPEN_INFORMATION,
    device: PDEVICE_OBJECT,
) -> BOOLEAN {
    if irp.is_null() || info.is_null() || device.is_null() {
        return 0;
    }
    // SAFETY: WDK callback pins IRP, stack, device, name and access state.
    unsafe {
        let stack = crate::dispatch::stack(irp);
        if stack.is_null() || (*stack).MajorFunction != 0 {
            return 0;
        }
        let device = (*stack).DeviceObject;
        if !crate::driver::owns_device(device) || (*device).DeviceExtension.is_null() {
            return 0;
        }
        let Some(volume_ref) = crate::volume::reference_device(device) else {
            return 0;
        };
        let ext = (*device).DeviceExtension.cast::<devices::Extension>();
        if (*ext).kind != devices::Kind::Volume {
            return 0;
        }
        let volume = volume_ref.as_ptr();
        let flags = u32::from_le_bytes((*volume).params.bytes()[36..40].try_into().unwrap());
        if flags & (1 << 24) == 0 {
            return 0;
        }
        let file = (*stack).FileObject;
        if file.is_null() || !(*file).RelatedFileObject.is_null() {
            return 0;
        }
        let name = core::ptr::addr_of!((*file).FileName);
        let context = (*stack).Parameters.Create.SecurityContext;
        if context.is_null() || (*context).AccessState.is_null() {
            return 0;
        }
        let access = (*context).AccessState;
        let user = (*irp).RequestorMode != 0 || (*stack).Flags & SL_FORCE_ACCESS_CHECK as u8 != 0;
        let desired = (*access).RemainingDesiredAccess;
        if !permitted_request(user, desired, (*access).Flags & 1 != 0) {
            return 0;
        }
        let table = (*volume).files.as_mut_ptr();
        let node = resources::lookup_context(table, name);
        if node.is_null() {
            return 0;
        }
        KeEnterCriticalRegion();
        let root = if (*node).main_file.is_null() {
            node
        } else {
            (*node).main_file
        };
        let resource = ptr::addr_of_mut!((*(*root).nonpaged).main);
        if ExAcquireResourceSharedLite(resource, 1) == 0 {
            KeLeaveCriticalRegion();
            if resources::dereference(node) {
                crate::file::free_file_node(core::ptr::NonNull::new_unchecked(node.cast()));
            }
            return 0;
        }
        let mut tick = 0u64;
        let now = KeQueryInterruptTimePrecise(&mut tick);
        let allowed = if !user {
            true
        } else {
            let cache = &(*root.cast::<crate::file::OwnedFileNode>()).security_cache;
            if cache.data.is_null() || cache.len == 0 || cache.expires == 0 || now >= cache.expires
            {
                false
            } else {
                let mut granted = (*access).PreviouslyGrantedAccess;
                let mut access_status = 0;
                SeAccessCheck(
                    cache.data.cast(),
                    ptr::addr_of_mut!((*access).SubjectSecurityContext),
                    1,
                    desired,
                    granted,
                    ptr::null_mut(),
                    IoGetFileObjectGenericMapping(),
                    1,
                    &mut granted,
                    &mut access_status,
                ) != 0
            }
        };
        let snapshot = if allowed {
            let stream =
                resources::with_referenced_state(table, node, |state| state.valid_info(now))
                    .flatten();
            if root != node {
                let main = resources::with_referenced_state(table, root, |state| {
                    (state.basic_expires != 0 && now < state.basic_expires).then_some(state.info)
                })
                .flatten();
                stream
                    .zip(main)
                    .map(|(stream, main)| stream_view(stream, main))
            } else {
                stream
            }
        } else {
            None
        };
        ExReleaseResourceLite(resource);
        KeLeaveCriticalRegion();
        if resources::dereference(node) {
            crate::file::free_file_node(core::ptr::NonNull::new_unchecked(node.cast()));
        }
        let Some(value) = snapshot else { return 0 };
        let wire = ops::FileInfo {
            attributes: value.attributes,
            reparse_tag: value.reparse_tag,
            allocation_size: value.allocation_size,
            file_size: value.file_size,
            creation_time: value.creation_time,
            last_access_time: value.last_access_time,
            last_write_time: value.last_write_time,
            change_time: value.change_time,
            index_number: 0,
            hard_links: 1,
            ea_size: value.ea_size,
        };
        let state = ops::FileState {
            index_number: 0,
            delete_pending: false,
            directory: false,
            position: 0,
            extended_attributes: false,
        };
        let mut buffer = [0u8; 56];
        let Ok(length) = ops::copy_file_information(34, &wire, state, &mut buffer) else {
            return 0;
        };
        if crate::seh::copy(info.cast(), buffer.as_ptr().cast(), length).is_err() {
            return 0;
        }
        (*irp).IoStatus.__bindgen_anon_1.Status = 0;
        (*irp).IoStatus.Information = length as u64;
        1
    }
}

fn stream_view(
    mut stream: winfsp_driver::nodes::FileInfo,
    main: winfsp_driver::nodes::FileInfo,
) -> winfsp_driver::nodes::FileInfo {
    stream.attributes = main.attributes & !FILE_ATTRIBUTE_DIRECTORY;
    stream.reparse_tag = main.reparse_tag;
    stream.creation_time = main.creation_time;
    stream.last_access_time = main.last_access_time;
    stream.last_write_time = main.last_write_time;
    stream.change_time = main.change_time;
    stream.ea_size = main.ea_size;
    stream
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn user_fast_open_requires_only_attributes_and_traverse() {
        assert!(permitted_request(false, 0xffff, false));
        assert!(permitted_request(true, FILE_READ_ATTRIBUTES, true));
        assert!(!permitted_request(true, FILE_READ_ATTRIBUTES, false));
        assert!(!permitted_request(
            true,
            FILE_READ_ATTRIBUTES | FILE_READ_DATA,
            true
        ));
    }
    #[test]
    fn stream_view_preserves_stream_size_and_uses_main_basic_information() {
        let stream = winfsp_driver::nodes::FileInfo {
            file_size: 7,
            allocation_size: 4096,
            attributes: FILE_ATTRIBUTE_NORMAL,
            ..Default::default()
        };
        let main = winfsp_driver::nodes::FileInfo {
            file_size: 200,
            allocation_size: 8192,
            attributes: FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_HIDDEN,
            last_write_time: 42,
            ea_size: 24,
            ..Default::default()
        };
        let result = stream_view(stream, main);
        assert_eq!((result.file_size, result.allocation_size), (7, 4096));
        assert_eq!(result.attributes, FILE_ATTRIBUTE_HIDDEN);
        assert_eq!((result.last_write_time, result.ea_size), (42, 24));
    }
}
