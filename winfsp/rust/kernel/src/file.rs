//! Native IRP adapters for locally fulfilled information queries.
//! All locking, output-buffer mapping and IRP lifetime management remain with
//! the driver dispatch layer. These functions never complete or queue an IRP.
use crate::wdk::{IO_STACK_LOCATION, IRP};
use winfsp_driver::{
    ops::{self, FileInfo, FileState, VolumeGeometry, VolumeInfo},
    status::{INVALID_PARAMETER, SUCCESS, Status},
};

/// Complete a local IRP_MJ_QUERY_INFORMATION into a pre-mapped output buffer.
///
/// # Safety
/// `irp` and `stack` must be valid, aligned, exclusively owned live kernel
/// objects; `stack` must be this IRP's current stack location. `output` must be
/// the locked or kernel-owned query buffer and must not alias either object.
pub unsafe fn query_file(
    irp: *mut IRP,
    stack: *const IO_STACK_LOCATION,
    output: &mut [u8],
    info: &FileInfo,
    state: FileState,
) -> Status {
    if irp.is_null() || stack.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: Guaranteed by this function's contract; read only the active union member.
    let major = unsafe { (*stack).MajorFunction };
    if major != 5 {
        return INVALID_PARAMETER;
    }
    // SAFETY: The major code selects this initialized stack union member.
    let (length, class) = unsafe {
        (
            (*stack).Parameters.QueryFile.Length as usize,
            (*stack).Parameters.QueryFile.FileInformationClass as u32,
        )
    };
    let result = if length > output.len() {
        Err(INVALID_PARAMETER)
    } else {
        ops::copy_file_information(class, info, state, &mut output[..length])
    };
    let (status, written) = match result {
        Ok(n) => (SUCCESS, n),
        Err(e) => (e, 0),
    };
    // SAFETY: Caller provides exclusive access to the live IRP.
    unsafe {
        (*irp).IoStatus.__bindgen_anon_1.Status = status.0 as i32;
        (*irp).IoStatus.Information = written as u64;
    }
    status
}

/// Complete a local IRP_MJ_QUERY_VOLUME_INFORMATION into a mapped buffer.
///
/// # Safety
/// The same object, aliasing and mapping requirements as `query_file` apply.
pub unsafe fn query_volume(
    irp: *mut IRP,
    stack: *const IO_STACK_LOCATION,
    output: &mut [u8],
    info: &VolumeInfo<'_>,
    geometry: VolumeGeometry,
) -> Status {
    if irp.is_null() || stack.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: The caller validates the stack; only its active union member is read.
    let major = unsafe { (*stack).MajorFunction };
    if major != 10 {
        return INVALID_PARAMETER;
    }
    // SAFETY: The major code selects this initialized stack union member.
    let (length, class) = unsafe {
        (
            (*stack).Parameters.QueryVolume.Length as usize,
            (*stack).Parameters.QueryVolume.FsInformationClass as u32,
        )
    };
    let result = if length > output.len() {
        Err(INVALID_PARAMETER)
    } else {
        ops::copy_volume_information(class, info, geometry, &mut output[..length])
    };
    let (status, written) = match result {
        Ok(r) => (r.status, r.written),
        Err(e) => (e, 0),
    };
    // SAFETY: Caller provides exclusive access to the live IRP.
    unsafe {
        (*irp).IoStatus.__bindgen_anon_1.Status = status.0 as i32;
        (*irp).IoStatus.Information = written as u64;
    }
    status
}

/// Caller-supplied create details after kernel access checks, name resolution,
/// token duplication and self-relative descriptor capture have completed.
pub struct CreateDetails<'a> {
    pub name: &'a [u8],
    pub allocation_size: u64,
    pub access_token: u64,
    pub desired_access: u32,
    pub granted_access: u32,
    pub flags: u32,
    pub named_stream: u16,
    pub security_descriptor: &'a [u8],
    pub extra: &'a [u8],
}
/// Encode the native create stack into a WinFsp transaction. The returned bytes
/// borrow `request_buffer`; they must be copied or retained until queue use.
pub fn normalized_create_attributes(options: u32, attributes: u32) -> u32 {
    (attributes
        & !(crate::wdk::FILE_ATTRIBUTE_NORMAL
            | crate::wdk::FILE_ATTRIBUTE_DIRECTORY
            | crate::wdk::FILE_ATTRIBUTE_REPARSE_POINT))
        | if options & crate::wdk::FILE_DIRECTORY_FILE != 0 {
            crate::wdk::FILE_ATTRIBUTE_DIRECTORY
        } else {
            0
        }
}

/// # Safety
/// Both pointers must designate this dispatch's live IRP and current stack.
/// All pointed-to create data must already have been captured by the caller.
pub unsafe fn prepare_create<'a>(
    irp: *const IRP,
    stack: *const IO_STACK_LOCATION,
    request_buffer: &'a mut [u8],
    hint: core::num::NonZeroU64,
    details: CreateDetails<'_>,
) -> Result<&'a [u8], Status> {
    if irp.is_null() || stack.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: The caller guarantees valid live objects for this dispatch.
    if unsafe { (*stack).MajorFunction } != 0 {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Major function identifies the active Create union member.
    let (options, attributes, share) = unsafe {
        (
            (*stack).Parameters.Create.Options,
            (*stack).Parameters.Create.FileAttributes as u32,
            (*stack).Parameters.Create.ShareAccess as u32,
        )
    };
    // WinFsp derives the directory attribute from the create option rather
    // than trusting the attributes supplied by the I/O manager.
    let attributes = normalized_create_attributes(options, attributes);
    let mut request = ops::RequestBuilder::new(request_buffer, ops::CREATE, hint)?;
    request.create(ops::Create {
        name: details.name,
        options,
        attributes: if details.named_stream == 0 {
            attributes
        } else {
            0
        },
        allocation_size: details.allocation_size,
        access_token: details.access_token,
        desired_access: details.desired_access,
        granted_access: details.granted_access,
        share_access: share,
        flags: details.flags,
        named_stream: details.named_stream,
        security_descriptor: if details.named_stream == 0 {
            details.security_descriptor
        } else {
            &[]
        },
        extra: if details.named_stream == 0 {
            details.extra
        } else {
            &[]
        },
    })?;
    Ok(request.finish())
}

/// Build a cleanup or close request using contexts retained by the file node.
/// Cleanup flags and name must come from the synchronized file state.
///
/// # Safety
/// Both pointers must designate this dispatch's live IRP and current stack.
pub unsafe fn prepare_cleanup_or_close<'a>(
    irp: *const IRP,
    stack: *const IO_STACK_LOCATION,
    request_buffer: &'a mut [u8],
    hint: core::num::NonZeroU64,
    contexts: (u64, u64),
    flags: u32,
    name: &[u8],
) -> Result<&'a [u8], Status> {
    if irp.is_null() || stack.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller supplies the live current stack location.
    let kind = match unsafe { (*stack).MajorFunction } {
        18 => ops::CLEANUP,
        2 => ops::CLOSE,
        _ => return Err(INVALID_PARAMETER),
    };
    let mut request = ops::RequestBuilder::new(request_buffer, kind, hint)?;
    request.contexts(contexts.0, contexts.1);
    if kind == ops::CLEANUP {
        request.cleanup(flags, name)?;
    } else if flags != 0 || !name.is_empty() {
        return Err(INVALID_PARAMETER);
    }
    Ok(request.finish())
}

/// Build a query transaction for a native IRP. The caller supplies the current
/// user-mode contexts and owns the queue and cancellation lifecycle.
///
/// # Safety
/// `irp` and `stack` must be live and refer to the same current request.
pub unsafe fn prepare_query(
    irp: *const IRP,
    stack: *const IO_STACK_LOCATION,
    request_buffer: &mut [u8],
    hint: core::num::NonZeroU64,
    contexts: (u64, u64),
) -> Result<&[u8], Status> {
    if irp.is_null() || stack.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller guarantees a live stack; read QueryFile only for its major code.
    let major = unsafe { (*stack).MajorFunction };
    let kind = match major {
        5 => {
            // SAFETY: QueryFile is the active parameter member for major function 5.
            let class = unsafe { (*stack).Parameters.QueryFile.FileInformationClass as u32 };
            if class == 22 {
                ops::QUERY_STREAM
            } else {
                ops::QUERY_INFORMATION
            }
        }
        7 => ops::QUERY_EA,
        10 => ops::QUERY_VOLUME,
        20 => ops::QUERY_SECURITY,
        _ => return Err(INVALID_PARAMETER),
    };
    let mut request = ops::RequestBuilder::new(request_buffer, kind, hint)?;
    if kind != ops::QUERY_VOLUME {
        request.contexts(contexts.0, contexts.1);
    }
    Ok(request.finish())
}

/// Build a query-directory request after the caller has locked and mapped the
/// transaction buffer into the user-mode filesystem process.
///
/// # Safety
/// `irp` and `stack` must be live and belong to the same request. `address`
/// must remain mapped and writable by the filesystem process until completion.
#[allow(clippy::too_many_arguments)]
pub unsafe fn prepare_directory<'a>(
    irp: *const IRP,
    stack: *const IO_STACK_LOCATION,
    request_buffer: &'a mut [u8],
    hint: core::num::NonZeroU64,
    contexts: (u64, u64),
    address: core::num::NonZeroU64,
    length: u32,
    pattern: Option<&[u8]>,
    marker: Option<&[u8]>,
    flags: u32,
) -> Result<&'a [u8], Status> {
    if irp.is_null() || stack.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller supplies the live current stack.
    if unsafe { (*stack).MajorFunction } != 12 || unsafe { (*stack).MinorFunction } != 1 {
        return Err(INVALID_PARAMETER);
    }
    let mut request = ops::RequestBuilder::new(request_buffer, ops::QUERY_DIRECTORY, hint)?;
    request
        .contexts(contexts.0, contexts.1)
        .query_directory(address, length, pattern, marker, flags)?;
    Ok(request.finish())
}

/// Encode captured and checked EA or security input. Descriptor capture and
/// access checks must be performed by the caller before entering this helper.
///
/// # Safety
/// `irp` and `stack` are the live IRP and its current stack location. `input`
/// is an owned, stable kernel copy of the request data.
pub unsafe fn prepare_set_ea_or_security<'a>(
    irp: *const IRP,
    stack: *const IO_STACK_LOCATION,
    request_buffer: &'a mut [u8],
    hint: core::num::NonZeroU64,
    contexts: (u64, u64),
    input: &[u8],
) -> Result<&'a [u8], Status> {
    if irp.is_null() || stack.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: The caller guarantees a valid live stack.
    let major = unsafe { (*stack).MajorFunction };
    let kind = match major {
        8 => ops::SET_EA,
        21 => ops::SET_SECURITY,
        _ => return Err(INVALID_PARAMETER),
    };
    let mut req = ops::RequestBuilder::new(request_buffer, kind, hint)?;
    req.contexts(contexts.0, contexts.1);
    if kind == ops::SET_EA {
        // SAFETY: SetEa is active for IRP_MJ_SET_EA.
        if unsafe { (*stack).Parameters.SetEa.Length as usize } != input.len() {
            return Err(INVALID_PARAMETER);
        }
        let mut entries = ops::EaEntries::new(input);
        while entries.next_entry()?.is_some() {}
        req.set_ea(input)?;
    } else {
        ops::validate_security_descriptor(input)?;
        // SAFETY: SetSecurity is active for IRP_MJ_SET_SECURITY.
        let security_information = unsafe { (*stack).Parameters.SetSecurity.SecurityInformation };
        req.set_security(security_information, input)?;
    }
    Ok(req.finish())
}

/// Encode a captured and normalized set-information operation after native
/// share, access, paging and oplock checks have succeeded.
///
/// # Safety
/// The IRP and stack must be live, paired and exclusively owned for dispatch.
pub unsafe fn prepare_set_information<'a>(
    irp: *const IRP,
    stack: *const IO_STACK_LOCATION,
    request_buffer: &'a mut [u8],
    hint: core::num::NonZeroU64,
    contexts: (u64, u64),
    old_name: Option<&[u8]>,
    info: ops::SetInformation<'_>,
) -> Result<&'a [u8], Status> {
    if irp.is_null() || stack.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller guarantees the stack is live; verify its discriminant.
    if unsafe { (*stack).MajorFunction } != 6 {
        return Err(INVALID_PARAMETER);
    }
    let expected = match &info {
        ops::SetInformation::Basic { .. } => 4,
        ops::SetInformation::Disposition(_) => 13,
        ops::SetInformation::Allocation(_) => 19,
        ops::SetInformation::EndOfFile(_) => 20,
        ops::SetInformation::DispositionEx(_) => 64,
        ops::SetInformation::Rename { flags, .. } => {
            if flags.is_some() {
                65
            } else {
                10
            }
        }
    };
    // SAFETY: SetFile is the active stack union member for major function 6.
    if unsafe { (*stack).Parameters.SetFile.FileInformationClass as u32 } != expected {
        return Err(INVALID_PARAMETER);
    }
    let needs_name = matches!(
        info,
        ops::SetInformation::Rename { .. }
            | ops::SetInformation::Disposition(_)
            | ops::SetInformation::DispositionEx(_)
    );
    if needs_name != old_name.is_some() {
        return Err(INVALID_PARAMETER);
    }
    let mut req = ops::RequestBuilder::new(request_buffer, ops::SET_INFORMATION, hint)?;
    req.contexts(contexts.0, contexts.1);
    if let Some(name) = old_name {
        req.file_name(name)?;
    }
    req.set_information(info)?;
    Ok(req.finish())
}

/// Native objects already created and referenced by the filesystem before
/// publishing a successful open to the I/O manager.
pub struct OpenObjects {
    pub node: core::ptr::NonNull<crate::resources::NativeFileNode>,
    pub descriptor: core::ptr::NonNull<crate::resources::NativeDescriptor>,
    pub sections: core::ptr::NonNull<crate::wdk::SECTION_OBJECT_POINTERS>,
    pub vpb: Option<core::ptr::NonNull<crate::wdk::VPB>>,
    pub directory: bool,
    pub info_timeout_infinite: bool,
}
/// Attach a successful open to its FILE_OBJECT after access, share, oplock,
/// image-section and context-table checks have succeeded.
///
/// # Safety
/// The IRP and stack must be paired, live and exclusively owned. The objects
/// must have the exact WDK/FSRTL layouts expected by the kernel, and remain
/// referenced through close. The create security context and access state must
/// be valid for exclusive mutation. Synchronization is owned by the caller.
pub unsafe fn attach_open(
    irp: *mut IRP,
    stack: *const IO_STACK_LOCATION,
    opened: &ops::Opened<'_>,
    objects: OpenObjects,
) -> Result<(), Status> {
    if irp.is_null() || stack.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: The caller guarantees the stack belongs to this create dispatch.
    if unsafe { (*stack).MajorFunction } != 0 {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: This is the active Create stack member, with a live file object.
    let (file, security, options) = unsafe {
        (
            (*stack).FileObject,
            (*stack).Parameters.Create.SecurityContext,
            (*stack).Parameters.Create.Options,
        )
    };
    if file.is_null() || security.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller guarantees that the security context is live.
    let access = unsafe { (*security).AccessState };
    if access.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller keeps the descriptor and node references live.
    if !unsafe {
        objects
            .descriptor
            .as_ref()
            .references_node(objects.node.as_ptr())
    } {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller owns the object during create and maintains all references.
    unsafe {
        if !(*file).FsContext.is_null() || !(*file).FsContext2.is_null() {
            return Err(INVALID_PARAMETER);
        }
        (*access).RemainingDesiredAccess = 0;
        (*access).PreviouslyGrantedAccess = opened.granted_access;
        if let Some(vpb) = objects.vpb {
            (*file).Vpb = vpb.as_ptr();
        }
        (*file).SectionObjectPointer = objects.sections.as_ptr();
        (*file).PrivateCacheMap = core::ptr::null_mut();
        (*file).FsContext = objects.node.as_ptr().cast();
        (*file).FsContext2 = objects.descriptor.as_ptr().cast();
        // IoSetShareAccess/IoCheckShareAccess normally initialize these fields.
        // This driver accounts for sharing in Node, so mirror their FILE_OBJECT
        // bookkeeping for the cache manager and other Windows consumers.
        let granted = opened.granted_access;
        (*file).ReadAccess = u8::from(granted & 0x21 != 0);
        (*file).WriteAccess = u8::from(granted & 6 != 0);
        (*file).DeleteAccess = u8::from(granted & 0x10000 != 0);
        let share = (*stack).Parameters.Create.ShareAccess as u32;
        (*file).SharedRead = u8::from(share & 1 != 0);
        (*file).SharedWrite = u8::from(share & 2 != 0);
        (*file).SharedDelete = u8::from(share & 4 != 0);
        if !objects.directory && opened.info.attributes & crate::wdk::FILE_ATTRIBUTE_TEMPORARY != 0
        {
            (*file).Flags |= crate::wdk::FO_TEMPORARY_FILE;
        }
        if objects.info_timeout_infinite
            && options & crate::wdk::FILE_NO_INTERMEDIATE_BUFFERING == 0
            && !opened.disable_cache
        {
            (*file).Flags |= crate::wdk::FO_CACHE_SUPPORTED;
        }
    }
    Ok(())
}

/// Mark the file object only after cleanup has released locks, notifications,
/// mappings, and node ownership and the posted operation has completed.
///
/// # Safety
/// The file object must be live and exclusively owned by this cleanup path.
pub unsafe fn mark_cleanup_complete(file: *mut crate::wdk::FILE_OBJECT) -> Result<(), Status> {
    if file.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller supplies exclusive ownership of a live FILE_OBJECT.
    unsafe {
        (*file).Flags |= crate::wdk::FO_CLEANUP_COMPLETE;
    }
    Ok(())
}

/// Result of updating the native FCB sizes and notifying the cache manager.
/// A cache failure requires the caller to perform WinFsp's flush, purge and
/// cache-uninitialization recovery before allowing further cached access.
#[cfg(not(test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeSizeUpdate {
    Applied,
    CacheRecoveryRequired(Status),
}

/// Publish already validated and allocation-unit-aligned file sizes to the
/// native FCB. `file` may be null when no cache notification is needed.
///
/// # Safety
/// The node must be live, pinned and exclusively locked with its FCB header
/// initialized. If `file` is nonnull it must reference the same node and be
/// valid for CcSetFileSizes; caller must be at the IRQL required by the WDK.
#[cfg(not(test))]
pub unsafe fn publish_file_sizes(
    node: *mut crate::resources::NativeFileNode,
    file: *mut crate::wdk::FILE_OBJECT,
    info: &winfsp_driver::nodes::FileInfo,
) -> Result<NativeSizeUpdate, Status> {
    if node.is_null()
        || info.allocation_size > i64::MAX as u64
        || info.file_size > i64::MAX as u64
        || info.allocation_size < info.file_size
    {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller holds the exclusive node lock and the initialized FCB.
    let common = unsafe {
        core::ptr::addr_of_mut!((*node).header).cast::<crate::wdk::FSRTL_COMMON_FCB_HEADER>()
    };
    // SAFETY: The node lock protects the initialized common header.
    unsafe {
        (*common).AllocationSize.QuadPart = info.allocation_size as i64;
        (*common).FileSize.QuadPart = info.file_size as i64;
    }
    if !file.is_null() {
        // SAFETY: Caller supplies the matching live FILE_OBJECT and locks;
        // the three contiguous sizes have the WDK CC_FILE_SIZES layout.
        let status = unsafe {
            crate::seh::guarded::CcSetFileSizes(
                file,
                core::ptr::addr_of_mut!((*common).AllocationSize).cast(),
            )
        };
        if let Err(status) = status {
            return Ok(NativeSizeUpdate::CacheRecoveryRequired(status));
        }
    }
    Ok(NativeSizeUpdate::Applied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::{num::NonZeroU64, ptr::NonNull};
    #[test]
    fn stream_basic_update_keeps_main_directory_and_sizes() {
        let mut main = winfsp_driver::nodes::Node::new(9);
        main.info.attributes = crate::wdk::FILE_ATTRIBUTE_DIRECTORY;
        main.info.file_size = 100;
        main.info.allocation_size = 4096;
        main.info_expires = 13;
        let stream = winfsp_driver::nodes::FileInfo {
            attributes: crate::wdk::FILE_ATTRIBUTE_HIDDEN,
            file_size: 2,
            allocation_size: 4096,
            creation_time: 20,
            last_write_time: 30,
            ea_size: 40,
            ..Default::default()
        };
        merge_stream_basic(&mut main, &stream, 77);
        assert_eq!(
            main.info.attributes,
            crate::wdk::FILE_ATTRIBUTE_DIRECTORY | crate::wdk::FILE_ATTRIBUTE_HIDDEN
        );
        assert_eq!(
            (main.info.file_size, main.info.allocation_size),
            (100, 4096)
        );
        assert_eq!(
            (
                main.info.creation_time,
                main.info.last_write_time,
                main.info.ea_size
            ),
            (20, 30, 40)
        );
        assert_eq!(
            (main.info_expires, main.basic_expires, main.info_change),
            (13, 77, 1)
        );
    }
    #[test]
    fn attach_sets_native_file_object_and_access_state() {
        // WDK objects consist of zero-valid integer, pointer and union fields.
        // SAFETY: WDK structs here have zero-valid fields.
        let mut irp: IRP = unsafe { core::mem::zeroed() };
        // SAFETY: WDK structs here have zero-valid fields.
        let mut stack: IO_STACK_LOCATION = unsafe { core::mem::zeroed() };
        // SAFETY: WDK structs here have zero-valid fields.
        let mut file: crate::wdk::FILE_OBJECT = unsafe { core::mem::zeroed() };
        // SAFETY: WDK structs here have zero-valid fields.
        let mut security: crate::wdk::_IO_SECURITY_CONTEXT = unsafe { core::mem::zeroed() };
        // SAFETY: WDK structs here have zero-valid fields.
        let mut access: crate::wdk::_ACCESS_STATE = unsafe { core::mem::zeroed() };
        // SAFETY: WDK structs here have zero-valid fields.
        let mut sections: crate::wdk::SECTION_OBJECT_POINTERS = unsafe { core::mem::zeroed() };
        let mut node = crate::resources::fixture_node();
        let node_ptr = core::ptr::addr_of_mut!(node);
        // SAFETY: The node is held at a stable address for the descriptor lifetime.
        let mut descriptor =
            unsafe { crate::resources::NativeDescriptor::new(node_ptr, 0, 0) }.unwrap();
        stack.MajorFunction = 0;
        stack.FileObject = &mut file;
        stack.Parameters.Create.ShareAccess = 3;
        security.AccessState = &mut access;
        stack.Parameters.Create.SecurityContext = &mut security;
        let mut bytes = [0u8; 128];
        bytes[2..4].copy_from_slice(&128u16.to_le_bytes());
        bytes[4..8].copy_from_slice(&ops::CREATE.to_le_bytes());
        bytes[8..16].copy_from_slice(&1u64.to_le_bytes());
        bytes[40..44].copy_from_slice(&7u32.to_le_bytes());
        bytes[48..52].copy_from_slice(&crate::wdk::FILE_ATTRIBUTE_TEMPORARY.to_le_bytes());
        let response = ops::Response::parse(&bytes, ops::CREATE, NonZeroU64::MIN).unwrap();
        let opened = response.opened().unwrap();
        let objects = OpenObjects {
            node: NonNull::new(node_ptr).unwrap(),
            descriptor: NonNull::from(&mut descriptor),
            sections: NonNull::from(&mut sections),
            vpb: None,
            directory: false,
            info_timeout_infinite: true,
        };
        // SAFETY: The stack, objects and file/security state are live; this helper only stores the two opaque node pointers.
        unsafe { attach_open(&mut irp, &stack, &opened, objects) }.unwrap();
        assert_eq!(access.PreviouslyGrantedAccess, 7);
        assert_eq!(
            (file.ReadAccess, file.WriteAccess, file.DeleteAccess),
            (1, 1, 0)
        );
        assert_eq!(
            (file.SharedRead, file.SharedWrite, file.SharedDelete),
            (1, 1, 0)
        );
        assert!(!file.FsContext.is_null());
        assert_ne!(file.Flags & crate::wdk::FO_CACHE_SUPPORTED, 0);
        assert_ne!(file.Flags & crate::wdk::FO_TEMPORARY_FILE, 0);
        // SAFETY: The file object is live and exclusively borrowed in this test.
        unsafe { mark_cleanup_complete(&mut file) }.unwrap();
        assert_ne!(file.Flags & crate::wdk::FO_CLEANUP_COMPLETE, 0);
        // SAFETY: No further use of the file object or descriptor occurs.
        assert!(unsafe { descriptor.close() }.is_null());
    }

    #[test]
    fn create_request_normalizes_windows_attributes() {
        // SAFETY: These WDK packet types have zero-valid representations.
        let irp: IRP = unsafe { core::mem::zeroed() };
        // SAFETY: These WDK packet types have zero-valid representations.
        let mut stack: IO_STACK_LOCATION = unsafe { core::mem::zeroed() };
        stack.MajorFunction = 0;
        let name = [b'\\', 0, b'd', 0, 0, 0];
        let details = || CreateDetails {
            name: &name,
            allocation_size: 0,
            access_token: 0,
            desired_access: 0,
            granted_access: 0,
            flags: 0,
            named_stream: 0,
            security_descriptor: &[],
            extra: &[],
        };
        let mut bytes = [0u8; 512];
        stack.Parameters.Create.Options = crate::wdk::FILE_DIRECTORY_FILE;
        stack.Parameters.Create.FileAttributes =
            (crate::wdk::FILE_ATTRIBUTE_NORMAL | crate::wdk::FILE_ATTRIBUTE_REPARSE_POINT) as u16;
        // SAFETY: The packet and its Create union are initialized and live.
        let request =
            unsafe { prepare_create(&irp, &stack, &mut bytes, NonZeroU64::MIN, details()) }
                .unwrap();
        assert_eq!(
            u32::from_le_bytes(request[20..24].try_into().unwrap()),
            crate::wdk::FILE_ATTRIBUTE_DIRECTORY
        );
        stack.Parameters.Create.Options = 0;
        stack.Parameters.Create.FileAttributes = (crate::wdk::FILE_ATTRIBUTE_NORMAL
            | crate::wdk::FILE_ATTRIBUTE_DIRECTORY
            | crate::wdk::FILE_ATTRIBUTE_READONLY)
            as u16;
        // SAFETY: The packet and its Create union are initialized and live.
        let request =
            unsafe { prepare_create(&irp, &stack, &mut bytes, NonZeroU64::MIN, details()) }
                .unwrap();
        assert_eq!(
            u32::from_le_bytes(request[20..24].try_into().unwrap()),
            crate::wdk::FILE_ATTRIBUTE_READONLY
        );
    }
}

/// Preserve the required length on a security probe without asking the I/O
/// manager to copy that many bytes from an undersized buffered allocation.
unsafe fn finish_security_query(irp: *mut IRP, status: Status, length: u32) -> Status {
    // SAFETY: caller exclusively owns the live IRP through completion.
    unsafe {
        let status = if status == winfsp_driver::status::BUFFER_TOO_SMALL {
            (*irp).Flags &= !crate::wdk::IRP_INPUT_OPERATION;
            winfsp_driver::status::BUFFER_OVERFLOW
        } else {
            status
        };
        (*irp).IoStatus.__bindgen_anon_1.Status = status.0 as i32;
        (*irp).IoStatus.Information = length as u64;
        status
    }
}

/// Run the Windows security manager's descriptor projection for a native
/// query-security IRP. Caller keeps the cached self-relative descriptor locked
/// and alive throughout the operation and supplies a captured output buffer.
///
/// # Safety
/// `irp` and `stack` must be paired, live and exclusively owned. `output`
/// must be the mapped output buffer and must not alias either IRP object or
/// `descriptor`. Caller must meet SeQuerySecurityDescriptorInfo IRQL rules.
#[cfg(not(test))]
pub unsafe fn query_security(
    irp: *mut IRP,
    stack: *const IO_STACK_LOCATION,
    output: &mut [u8],
    descriptor: &[u8],
) -> Status {
    if irp.is_null() || stack.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: Caller provides live objects and exclusive IRP ownership.
    unsafe {
        let mut length = 0u32;
        let status = if (*stack).MajorFunction != 20 {
            INVALID_PARAMETER
        } else {
            let mut information = (*stack).Parameters.QuerySecurity.SecurityInformation;
            let requested = (*stack).Parameters.QuerySecurity.Length as usize;
            if requested > output.len() || descriptor.len() > u32::MAX as usize {
                INVALID_PARAMETER
            } else if ops::validate_security_descriptor(descriptor).is_err() {
                Status(0xc0000079)
            } else if let Some(offset) = descriptor.len().checked_add(15).map(|n| n & !15) {
                if let Some(total) = offset.checked_add(requested.max(1)) {
                    let p =
                        crate::wdk::ExAllocatePool2(0x40, total as u64, FILE_POOL_TAG).cast::<u8>();
                    if p.is_null() {
                        winfsp_driver::status::INSUFFICIENT_RESOURCES
                    } else {
                        core::ptr::copy_nonoverlapping(descriptor.as_ptr(), p, descriptor.len());
                        let status = if crate::wdk::RtlValidRelativeSecurityDescriptor(
                            p.cast(),
                            descriptor.len() as u32,
                            0,
                        ) == 0
                        {
                            Status(0xc0000079)
                        } else {
                            let mut object_descriptor = p.cast();
                            length = requested as u32;
                            let result = crate::seh::guarded::SeQuerySecurityDescriptorInfo(
                                &mut information,
                                p.add(offset).cast(),
                                &mut length,
                                &mut object_descriptor,
                            );
                            let mut status = match result {
                                Ok(code) => Status(code as u32),
                                Err(error) => error,
                            };
                            if status.success() {
                                if length as usize > requested {
                                    status = winfsp_driver::status::INTERNAL_ERROR;
                                    length = 0;
                                } else {
                                    core::ptr::copy_nonoverlapping(
                                        p.add(offset),
                                        output.as_mut_ptr(),
                                        length as usize,
                                    );
                                }
                            }
                            status
                        };
                        crate::wdk::ExFreePoolWithTag(p.cast(), FILE_POOL_TAG);
                        status
                    }
                } else {
                    INVALID_PARAMETER
                }
            } else {
                INVALID_PARAMETER
            }
        };
        finish_security_query(irp, status, length)
    }
}

/// Result of publishing a candidate node. A returned existing node carries a
/// new table lookup reference; its recipient must eventually release it.
pub enum PublishedNode {
    Inserted,
    Existing(core::ptr::NonNull<crate::resources::NativeFileNode>),
}
/// Publish a prepared node, or acquire a reference to the existing node when
/// another create won the name race. A disappearing winner asks the caller to
/// retry. The caller retains its original candidate reference in all cases.
///
/// # Safety
/// The initialized table, name storage and candidate must be live and pinned,
/// protected as required by the context-table API; call at PASSIVE_LEVEL.
pub unsafe fn publish_candidate(
    table: *mut crate::resources::NativeContextTable,
    name: *const crate::wdk::UNICODE_STRING,
    candidate: *mut crate::resources::NativeFileNode,
) -> Result<PublishedNode, Status> {
    if table.is_null() || name.is_null() || candidate.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller supplies a valid protected table, name and candidate.
    let result = unsafe { crate::resources::insert_context(table, name, candidate) };
    if result >= 0 {
        return Ok(PublishedNode::Inserted);
    }
    if result as u32 != 0xc0000035 {
        return Err(Status(result as u32));
    }
    // SAFETY: The table remains live and lookup returns its own node reference.
    let existing = unsafe { crate::resources::lookup_context(table, name) };
    match core::ptr::NonNull::new(existing) {
        Some(node) => Ok(PublishedNode::Existing(node)),
        None => Err(Status(0xc000022d)),
    }
}

/// Detach a FILE_OBJECT after cleanup and close processing and release the
/// descriptor-owned node reference exactly once. A nonnull return is the
/// caller's final node reference and requires FCB teardown and deallocation.
/// Descriptor storage itself remains owned by the caller.
///
/// # Safety
/// The FILE_OBJECT and descriptor are live and exclusively owned; no callback
/// or outstanding IRP may continue to access them after this call. Cleanup,
/// cache teardown and context-table policy have already been handled.
pub unsafe fn detach_closed_file(
    file: *mut crate::wdk::FILE_OBJECT,
) -> Result<*mut crate::resources::NativeFileNode, Status> {
    if file.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: The file object is live and exclusively held by this close path.
    let descriptor = unsafe {
        (*file)
            .FsContext2
            .cast::<crate::resources::NativeDescriptor>()
    };
    if descriptor.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller guarantees the descriptor lifetime and all users drained.
    unsafe {
        (*file).FsContext = core::ptr::null_mut();
        (*file).FsContext2 = core::ptr::null_mut();
    }
    // SAFETY: This path owns the descriptor's one remaining close operation.
    Ok(unsafe { (*descriptor).close() })
}

/// Remove only a matching node from the table and release the table reference.
/// A nonnull return identifies the final reference to be torn down by caller.
///
/// # Safety
/// The table and name remain live, the expected node is protected by a
/// separate reference, and the caller observes all table and IRQL contracts.
pub unsafe fn unpublish_node(
    table: *mut crate::resources::NativeContextTable,
    name: *const crate::wdk::UNICODE_STRING,
    expected: *mut crate::resources::NativeFileNode,
) -> Result<*mut crate::resources::NativeFileNode, Status> {
    if table.is_null() || name.is_null() || expected.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: The caller supplies a protected table, name and expected node.
    let Some(entry) = (unsafe { crate::resources::remove_context_if_node(table, name, expected) })
    else {
        return Ok(core::ptr::null_mut());
    };
    // SAFETY: Removal transferred exactly one table-owned reference to us.
    let last = unsafe { crate::resources::dereference(entry.node) };
    Ok(if last {
        entry.node
    } else {
        core::ptr::null_mut()
    })
}

/// Best-effort close transaction posted after the FILE_OBJECT and native
/// descriptor have been detached. The transaction owns no native pointer.
pub struct CloseOperation {
    pub node_context: u64,
    pub handle_context: u64,
}
// SAFETY: CloseOperation holds no pointers or external resources; transport
// uniquely owns it and the IRP until finish returns.
unsafe impl crate::transport::Operation for CloseOperation {
    unsafe fn encode(
        &mut self,
        _irp: crate::wdk::PIRP,
        hint: core::num::NonZeroU64,
        out: &mut [u8],
    ) -> Result<usize, Status> {
        let mut request = ops::RequestBuilder::new(out, ops::CLOSE, hint)?;
        request.contexts(self.node_context, self.handle_context);
        Ok(request.finish().len())
    }
    unsafe fn finish(
        &mut self,
        _irp: crate::wdk::PIRP,
        _result: Result<&winfsp_driver::wire::Reply<'_>, Status>,
    ) -> (Status, usize) {
        // Local teardown is already complete; upstream completes the
        // best-effort CLOSE IRP successfully regardless of its reply.
        (SUCCESS, 0)
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;
    use crate::transport::Operation;
    #[test]
    fn close_transport_encodes_context_and_finishes_after_queue_cancellation() {
        let mut operation = CloseOperation {
            node_context: 11,
            handle_context: 12,
        };
        let mut bytes = [0u8; 128];
        // SAFETY: CloseOperation never reads the IRP pointer.
        let len = unsafe {
            operation.encode(
                core::ptr::null_mut(),
                core::num::NonZeroU64::MIN,
                &mut bytes,
            )
        }
        .unwrap();
        assert_eq!(len, 88);
        assert_eq!(&bytes[16..24], &11u64.to_le_bytes());
        assert_eq!(&bytes[24..32], &12u64.to_le_bytes());
        let mut frame = [0u8; 128];
        frame[2..4].copy_from_slice(&128u16.to_le_bytes());
        frame[4..8].copy_from_slice(&ops::CLOSE.to_le_bytes());
        frame[8..16].copy_from_slice(&1u64.to_le_bytes());
        let (reply, _) = winfsp_driver::wire::Reply::consume(&frame).unwrap();
        // SAFETY: CloseOperation does not dereference the IRP pointer.
        let result = unsafe { operation.finish(core::ptr::null_mut(), Ok(&reply)) };
        assert_eq!(result, (SUCCESS, 0));
        // SAFETY: CloseOperation does not dereference the IRP pointer.
        let result = unsafe {
            operation.finish(core::ptr::null_mut(), Err(winfsp_driver::status::CANCELLED))
        };
        assert_eq!(result, (SUCCESS, 0));
    }
}

fn merge_stream_basic(
    main: &mut winfsp_driver::nodes::Node,
    stream: &winfsp_driver::nodes::FileInfo,
    expires: u64,
) {
    const DIRECTORY: u32 = crate::wdk::FILE_ATTRIBUTE_DIRECTORY;
    main.info.attributes = (main.info.attributes & DIRECTORY) | (stream.attributes & !DIRECTORY);
    main.info.reparse_tag = stream.reparse_tag;
    main.info.creation_time = stream.creation_time;
    main.info.last_access_time = stream.last_access_time;
    main.info.last_write_time = stream.last_write_time;
    main.info.change_time = stream.change_time;
    main.info.ea_size = stream.ea_size;
    main.basic_expires = expires;
    main.info_change = main.info_change.wrapping_add(1);
}

/// Commit a validated metadata response to a published native node and its
/// FCB while the caller holds the node's main resource. Cache recovery and
/// overwrite stream/EA invalidation must be carried out from the returned
/// effects before releasing the enclosing create/set operation.
///
/// # Safety
/// Node/table are live, pinned and referenced; caller holds the node's main
/// resource exclusively, has synchronized the handle and table lifetime, and
/// provides a matching live cache FILE_OBJECT or null. Caller is at PASSIVE_LEVEL.
#[cfg(not(test))]
#[allow(clippy::too_many_arguments)]
pub unsafe fn complete_native_metadata(
    table: *mut crate::resources::NativeContextTable,
    node: *mut crate::resources::NativeFileNode,
    file: *mut crate::wdk::FILE_OBJECT,
    response: &ops::Response<'_>,
    operation: ops::FileCompletion,
    allocation_unit: u64,
    expires: u64,
    main_file: bool,
    extended_attributes: bool,
) -> Result<(ops::FileCompletionEffect, Option<NativeSizeUpdate>), Status> {
    if table.is_null() || node.is_null() {
        return Err(INVALID_PARAMETER);
    }
    if allocation_unit == 0 {
        return Err(INVALID_PARAMETER);
    }
    if !response.status.success() {
        return Err(response.status);
    }
    let candidate = if operation == ops::FileCompletion::Open {
        response.opened()?.info
    } else {
        response.file_info(24)?
    };
    let size = candidate.allocation_size.max(candidate.file_size);
    let rem = size % allocation_unit;
    let aligned = if rem == 0 {
        size
    } else {
        size.checked_add(allocation_unit - rem)
            .ok_or(INVALID_PARAMETER)?
    };
    if aligned > i64::MAX as u64 || candidate.file_size > i64::MAX as u64 {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller holds the node resource; table API serializes node state.
    let result = unsafe {
        // A POSIX unlink can detach the name while an existing handle still
        // owns this node and may query or update its metadata.
        crate::resources::with_referenced_state(table, node, |state| {
            let effect = ops::apply_file_completion(
                response,
                state,
                operation,
                allocation_unit,
                expires,
                main_file,
                extended_attributes,
            )?;
            Ok::<_, Status>((effect, state.info, state.delete_pending))
        })
    }
    .ok_or(INVALID_PARAMETER)??;
    let (effect, info, delete_pending) = result;
    if !effect.updated {
        return Ok((effect, None));
    }
    // WinFsp stores stream sizes on the stream node but shares basic metadata
    // with the main file. The caller holds the main resource even for streams.
    // SAFETY: the stream retains a reference to its main file; the table lock
    // serializes both state updates and the caller owns the main resource.
    unsafe {
        let main = (*node).main_file;
        if !main.is_null() {
            crate::resources::with_referenced_state(table, main, |state| {
                merge_stream_basic(state, &info, expires)
            })
            .ok_or(INVALID_PARAMETER)?;
            crate::resources::invalidate_fast_info(main);
        }
    }
    // SAFETY: Caller holds the node main resource exclusively.
    unsafe { crate::resources::invalidate_fast_info(node) };
    // SAFETY: Caller holds the node main resource and the FILE_OBJECT is matched.
    let size_result = unsafe { publish_file_sizes(node, file, &info) }?;
    // SAFETY: The caller holds the node's main resource exclusively; failed
    // cache updates must disable fast I/O until the caller completes recovery.
    unsafe {
        if matches!(size_result, NativeSizeUpdate::Applied) {
            crate::resources::publish_fast_info(
                node,
                info,
                expires,
                (*node).is_directory,
                delete_pending,
            );
        } else {
            (*node).fast_cache_ready = false;
        }
    }
    Ok((effect, Some(size_result)))
}

/// Compute cleanup work while serializing access to the native node state.
/// The caller must retain the descriptor, node reference and handle until
/// `finish_native_cleanup`, including during asynchronous user-mode delivery.
///
/// # Safety
/// Table/node are live and referenced, `handle` belongs to this node, and all
/// operations on that handle are serialized, and the main resource is held
/// exclusively. Call at PASSIVE_LEVEL.
pub unsafe fn begin_native_cleanup(
    table: *mut crate::resources::NativeContextTable,
    node: *mut crate::resources::NativeFileNode,
    handle: &winfsp_driver::nodes::Handle,
    posix_delete: bool,
    already_posix_deleted: bool,
) -> Result<winfsp_driver::nodes::Cleanup, Status> {
    if table.is_null() || node.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller holds the node main resource exclusively.
    unsafe { crate::resources::invalidate_fast_info(node) };
    // SAFETY: Caller supplies a live referenced node; the table serializes state.
    unsafe {
        crate::resources::with_referenced_state(table, node, |state| {
            state.prepare_cleanup(handle, posix_delete, already_posix_deleted)
        })
    }
    .ok_or(INVALID_PARAMETER)?
}

/// Commit the node's cleanup accounting while its main resource is held.
/// The caller must finish cache, oplock and file-object cleanup afterwards.
///
/// # Safety
/// Table/node/file and handle are live and exclusively owned for cleanup; all
/// other handle users and native cache/lock operations have been synchronized,
/// and the node main resource is held exclusively.
pub unsafe fn finish_native_cleanup(
    table: *mut crate::resources::NativeContextTable,
    node: *mut crate::resources::NativeFileNode,
    file: *mut crate::wdk::FILE_OBJECT,
    handle: &mut winfsp_driver::nodes::Handle,
    deleted: bool,
    allocation_unit: u64,
) -> Result<winfsp_driver::nodes::Cleanup, Status> {
    if table.is_null() || node.is_null() || file.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller holds the node main resource exclusively.
    unsafe { crate::resources::invalidate_fast_info(node) };
    // SAFETY: Caller supplies a live referenced node; table serializes state.
    let result = unsafe {
        crate::resources::cleanup_with_stream_sharing(table, node, handle, deleted, allocation_unit)
    }?;
    Ok(result)
}

/// Close a cleaned handle and drop its native descriptor reference. The caller
/// uses the returned boolean to decide whether to unpublish the matching name;
/// a nonnull final-node pointer must be torn down after all references drain.
///
/// # Safety
/// Caller owns the live FILE_OBJECT and descriptor, retains a node reference,
/// has drained all operations using this handle and holds required node locks.
pub unsafe fn finish_native_close(
    table: *mut crate::resources::NativeContextTable,
    node: *mut crate::resources::NativeFileNode,
    file: *mut crate::wdk::FILE_OBJECT,
    handle: &mut winfsp_driver::nodes::Handle,
    allocation_unit: u64,
) -> Result<(bool, *mut crate::resources::NativeFileNode), Status> {
    if table.is_null()
        || node.is_null()
        || file.is_null()
        || handle.state() != winfsp_driver::nodes::HandleState::Cleaned
    {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller guarantees exclusive access to this live file object.
    let (file_node, descriptor) = unsafe {
        (
            (*file).FsContext.cast::<crate::resources::NativeFileNode>(),
            (*file)
                .FsContext2
                .cast::<crate::resources::NativeDescriptor>(),
        )
    };
    if file_node != node || descriptor.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Descriptor and node references remain live through this operation.
    if !unsafe { (*descriptor).references_node(node) } {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller owns a live node reference; table serializes node state.
    let unindex = unsafe {
        crate::resources::with_referenced_state(table, node, |state| {
            state.close(handle, allocation_unit)
        })
    }
    .ok_or(INVALID_PARAMETER)??;
    // SAFETY: The caller has drained all other file and descriptor users.
    let final_node = unsafe { detach_closed_file(file) }?;
    Ok((unindex, final_node))
}

/// Commit share/access accounting for a published node after Windows access,
/// security, oplock and section checks have completed. The descriptor must
/// already hold its own node reference; on error it remains caller-owned.
///
/// # Safety
/// The table, node and descriptor are live and referenced, caller serializes
/// this create against related cleanup/close and holds required node locks.
pub unsafe fn begin_native_open(
    table: *mut crate::resources::NativeContextTable,
    node: *mut crate::resources::NativeFileNode,
    descriptor: *const crate::resources::NativeDescriptor,
    open: winfsp_driver::nodes::Open,
    additional_access: u8,
    writable_section: bool,
) -> Result<winfsp_driver::nodes::Handle, Status> {
    if table.is_null() || node.is_null() || descriptor.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller keeps descriptor and node alive across this identity check.
    if !unsafe { (*descriptor).references_node(node) } {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller holds the node resource; table serializes node state.
    unsafe {
        crate::resources::open_with_stream_sharing(
            table,
            node,
            open,
            additional_access,
            writable_section,
        )
    }
}

const FILE_POOL_TAG: u32 = u32::from_le_bytes(*b"fFsW");
const NONPAGED_POOL: u64 = 0x40;
/// Pinned, nonpaged allocation backing the native FCB and its counted name.
#[repr(C)]
pub struct OwnedFileNode {
    pub native: crate::resources::NativeFileNode,
    pub resources: crate::resources::NativeResources,
    pub sections: crate::wdk::SECTION_OBJECT_POINTERS,
    pub security_cache: crate::fastopen::SecurityCache,
    pub posix_deleted: bool,
    detached_next: *mut OwnedFileNode,
    detached_refs: usize,
    pub volume: crate::volume::Reference,
    pub device: crate::wdk::PDEVICE_OBJECT,
    pub name: crate::wdk::UNICODE_STRING,
}
/// Pinned, nonpaged handle descriptor. Handle state is initialized only after
/// access and sharing checks succeed; it is moved out during close.
#[repr(C)]
pub struct OwnedFileDescriptor {
    pub native: crate::resources::NativeDescriptor,
    pub directory: crate::directory::Cursor,
    pub main_open: Option<MainFileOpenResult>,
    pub granted_access: u32,
    pub traverse_privilege: bool,
    pub did_set_attributes: bool,
    pub did_set_access_time: bool,
    pub did_set_write_time: bool,
    pub did_set_change_time: bool,
    pub did_set_security: bool,
    pub did_set_reparse_point: bool,
    pub did_set_metadata: bool,
    pub posix_delete: bool,
    pub volume: crate::volume::Reference,
    pub handle: core::mem::MaybeUninit<winfsp_driver::nodes::Handle>,
    pub handle_initialized: bool,
}
const _: () = {
    assert!(core::mem::offset_of!(OwnedFileNode, native) == 0);
    assert!(core::mem::size_of::<OwnedFileNode>() <= i16::MAX as usize);
    assert!(core::mem::offset_of!(OwnedFileDescriptor, native) == 0);
};

/// Allocate pinned node, resources, section pointers and UTF-16 name storage.
/// Returned node starts with one caller-owned reference.
///
/// # Safety
/// `device` is live for the call; caller performs all operations at permitted
/// IRQL and eventually releases and destroys the node after all users drain.
pub unsafe fn allocate_file_node(
    volume: *mut crate::volume::Volume,
    device: crate::wdk::PDEVICE_OBJECT,
    name: &[u16],
) -> Result<core::ptr::NonNull<OwnedFileNode>, Status> {
    if volume.is_null() || device.is_null() || name.len() > ((u16::MAX as usize - 2) / 2) {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller keeps the volume live until rundown acquisition returns.
    let volume_ref =
        unsafe { crate::volume::reference(volume) }.ok_or(winfsp_driver::status::CANCELLED)?;
    let n = name.len().checked_mul(2).ok_or(INVALID_PARAMETER)?;
    let total = core::mem::size_of::<OwnedFileNode>()
        .checked_add(n + 2)
        .ok_or(INVALID_PARAMETER)?;
    // SAFETY: WDK allocates `total` bytes of aligned nonpaged pool.
    let allocation =
        unsafe { crate::wdk::ExAllocatePool2(NONPAGED_POOL, total as u64, FILE_POOL_TAG) }
            .cast::<OwnedFileNode>();
    if allocation.is_null() {
        return Err(winfsp_driver::status::INSUFFICIENT_RESOURCES);
    }
    // SAFETY: Allocation has the calculated extent and is exclusively owned.
    unsafe {
        core::ptr::write_bytes(allocation.cast::<u8>(), 0, total);
        let status = crate::resources::initialize(
            core::ptr::addr_of_mut!((*allocation).native),
            core::ptr::addr_of_mut!((*allocation).resources),
        );
        if status < 0 {
            crate::wdk::ExFreePoolWithTag(allocation.cast(), FILE_POOL_TAG);
            return Err(Status(status as u32));
        }
        crate::resources::set_lock_completion(
            core::ptr::addr_of_mut!((*allocation).native),
            Some(file_lock_complete),
        );
        let common = core::ptr::addr_of_mut!((*allocation).native.header)
            .cast::<crate::wdk::FSRTL_COMMON_FCB_HEADER>();
        (*common).NodeByteSize = core::mem::size_of::<OwnedFileNode>() as i16;
        let buffer = allocation
            .cast::<u8>()
            .add(core::mem::size_of::<OwnedFileNode>())
            .cast::<u16>();
        core::ptr::copy_nonoverlapping(name.as_ptr(), buffer, name.len());
        (*allocation).name.Length = n as u16;
        (*allocation).name.MaximumLength = (n + 2) as u16;
        (*allocation).name.Buffer = buffer;
        crate::wdk::ObfReferenceObject(device.cast());
        (*allocation).device = device;
        core::ptr::addr_of_mut!((*allocation).volume).write(volume_ref);
        Ok(core::ptr::NonNull::new_unchecked(allocation))
    }
}
/// Destroy a node whose last reference was released, and release its device.
///
/// # Safety
/// `node` is a live allocation from allocate_file_node, has zero references,
/// no table membership, cached callbacks, descriptors or outstanding IRPs.
pub unsafe fn free_file_node(node: core::ptr::NonNull<OwnedFileNode>) {
    // SAFETY: Caller owns the last released node and has drained users.
    unsafe {
        let p = node.as_ptr();
        let device = (*p).device;
        let name = (*p).name.Buffer;
        let inline_name = p
            .cast::<u8>()
            .add(core::mem::size_of::<OwnedFileNode>())
            .cast::<u16>();
        if !name.is_null() && name != inline_name {
            crate::wdk::ExFreePoolWithTag(name.cast(), u32::from_le_bytes(*b"FspN"));
        }
        let main = (*p).native.main_file;
        (*p).native.main_file = core::ptr::null_mut();
        crate::fastopen::invalidate_security(core::ptr::addr_of_mut!((*p).native));
        crate::resources::destroy(core::ptr::addr_of_mut!((*p).native));
        crate::wdk::ObfDereferenceObject(device.cast());
        core::ptr::drop_in_place(core::ptr::addr_of_mut!((*p).volume));
        crate::wdk::ExFreePoolWithTag(p.cast(), FILE_POOL_TAG);
        if !main.is_null() && crate::resources::dereference(main) {
            free_file_node(core::ptr::NonNull::new_unchecked(main.cast()));
        }
    }
}
/// Allocate a descriptor with its own node reference; the handle is installed
/// only after successful open accounting.
///
/// # Safety
/// `node` is live and protected by a reference or context-table lock.
pub unsafe fn allocate_file_descriptor(
    volume: *mut crate::volume::Volume,
    node: *mut crate::resources::NativeFileNode,
    contexts: (u64, u64),
) -> Result<core::ptr::NonNull<OwnedFileDescriptor>, Status> {
    if node.is_null() || volume.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller keeps volume live until the rundown reference is acquired.
    let volume =
        unsafe { crate::volume::reference(volume) }.ok_or(winfsp_driver::status::CANCELLED)?;
    // SAFETY: WDK allocates aligned nonpaged storage for this descriptor.
    let p = unsafe {
        crate::wdk::ExAllocatePool2(
            NONPAGED_POOL,
            core::mem::size_of::<OwnedFileDescriptor>() as u64,
            FILE_POOL_TAG,
        )
    }
    .cast::<OwnedFileDescriptor>();
    if p.is_null() {
        return Err(winfsp_driver::status::INSUFFICIENT_RESOURCES);
    }
    // SAFETY: Caller holds a node reference throughout descriptor construction.
    let Some(native) =
        (unsafe { crate::resources::NativeDescriptor::new(node, contexts.0, contexts.1) })
    else {
        // SAFETY: Allocation is not published and is still exclusively owned.
        unsafe { crate::wdk::ExFreePoolWithTag(p.cast(), FILE_POOL_TAG) };
        return Err(winfsp_driver::status::INSUFFICIENT_RESOURCES);
    };
    // SAFETY: The pool allocation has enough room and is exclusively owned.
    unsafe {
        p.write(OwnedFileDescriptor {
            native,
            directory: crate::directory::Cursor::new(),
            main_open: None,
            granted_access: 0,
            traverse_privilege: false,
            did_set_attributes: false,
            did_set_access_time: false,
            did_set_write_time: false,
            did_set_change_time: false,
            did_set_security: false,
            did_set_reparse_point: false,
            did_set_metadata: false,
            posix_delete: false,
            volume,
            handle: core::mem::MaybeUninit::uninit(),
            handle_initialized: false,
        });
        Ok(core::ptr::NonNull::new_unchecked(p))
    }
}
/// Free an unpublished descriptor, or one already closed by detach_closed_file.
///
/// # Safety
/// The caller exclusively owns this allocation; its node reference has already
/// been released and its initialized handle has been consumed if applicable.
pub unsafe fn free_file_descriptor(descriptor: core::ptr::NonNull<OwnedFileDescriptor>) {
    // SAFETY: All descriptor users and references have been drained by caller.
    unsafe {
        core::ptr::drop_in_place(descriptor.as_ptr());
        crate::wdk::ExFreePoolWithTag(descriptor.as_ptr().cast(), FILE_POOL_TAG);
    }
}

unsafe extern "C" fn file_lock_complete(
    _context: crate::wdk::PVOID,
    irp: crate::wdk::PIRP,
) -> crate::wdk::NTSTATUS {
    // SAFETY: FsRtl supplies an exclusively owned, live lock IRP.
    let (status, information) = unsafe {
        (
            (*irp).IoStatus.__bindgen_anon_1.Status,
            (*irp).IoStatus.Information as usize,
        )
    };
    // SAFETY: FsRtl completion transfers the IRP to this callback exactly once.
    unsafe { crate::dispatch::complete(irp, Status(status as u32), information) }
}
/// Release an unpublished descriptor without an installed handle. A returned
/// node is the final reference and needs teardown; descriptor storage is freed.
///
/// # Safety
/// Caller exclusively owns an unpublished descriptor and no user can observe
/// it; its handle must not have been installed.
pub unsafe fn discard_unpublished_descriptor(
    descriptor: core::ptr::NonNull<OwnedFileDescriptor>,
) -> Result<*mut crate::resources::NativeFileNode, Status> {
    let p = descriptor.as_ptr();
    // SAFETY: Caller owns the live unpublished descriptor.
    if unsafe { (*p).handle_initialized } {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: The descriptor owns one node reference and is unpublished.
    let last = unsafe { (*p).native.close() };
    // SAFETY: Its node reference was released and no handle was initialized.
    unsafe { free_file_descriptor(descriptor) };
    Ok(last)
}

/// Associate an unpublished stream with a referenced main-file node. The
/// stream owns the acquired reference until its final teardown.
///
/// # Safety
/// Both nodes are live OwnedFileNode allocations. `stream` is unpublished and
/// exclusive, while `main` is protected from deletion by an existing reference.
pub unsafe fn link_named_stream(
    stream: core::ptr::NonNull<OwnedFileNode>,
    main: core::ptr::NonNull<OwnedFileNode>,
) -> Result<(), Status> {
    if stream == main {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller guarantees the nodes' lifetimes and exclusive stream use.
    unsafe {
        let s = core::ptr::addr_of_mut!((*stream.as_ptr()).native);
        let m = core::ptr::addr_of_mut!((*main.as_ptr()).native);
        if !(*s).main_file.is_null()
            || !(*m).main_file.is_null()
            || (*stream.as_ptr()).volume.as_ptr() != (*main.as_ptr()).volume.as_ptr()
        {
            return Err(INVALID_PARAMETER);
        }
        if !crate::resources::reference(m) {
            return Err(winfsp_driver::status::INSUFFICIENT_RESOURCES);
        }
        (*s).main_file = m;
    }
    Ok(())
}

/// Install an accounted open handle into the pinned native descriptor.
///
/// # Safety
/// Table and node are live; descriptor is unpublished, pinned, exclusively
/// owned, and already references node. Caller holds the required node lock.
pub unsafe fn begin_owned_open(
    table: *mut crate::resources::NativeContextTable,
    node: *mut crate::resources::NativeFileNode,
    descriptor: core::ptr::NonNull<OwnedFileDescriptor>,
    open: winfsp_driver::nodes::Open,
    additional_access: u8,
    writable_section: bool,
) -> Result<(), Status> {
    let p = descriptor.as_ptr();
    // SAFETY: Caller exclusively owns the initialized descriptor allocation.
    if unsafe { (*p).handle_initialized } {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller provides the node/table/descriptor synchronization.
    let handle = unsafe {
        begin_native_open(
            table,
            node,
            core::ptr::addr_of!((*p).native),
            open,
            additional_access,
            writable_section,
        )
    }?;
    // SAFETY: Descriptor remains private and its handle slot is uninitialized.
    unsafe {
        (*p).handle.write(handle);
        (*p).handle_initialized = true;
    }
    Ok(())
}
/// Close a cleaned owned handle and free its descriptor after detaching it.
/// The node must remain referenced by caller until table removal is decided.
///
/// # Safety
/// All pointers are live, file and descriptor are exclusive, no operation may
/// retain either, and caller holds independent node and volume references.
pub unsafe fn finish_owned_close(
    table: *mut crate::resources::NativeContextTable,
    node: *mut crate::resources::NativeFileNode,
    file: *mut crate::wdk::FILE_OBJECT,
    descriptor: core::ptr::NonNull<OwnedFileDescriptor>,
    unit: u64,
) -> Result<bool, Status> {
    let p = descriptor.as_ptr();
    // SAFETY: Caller exclusively owns the file object and descriptor.
    if file.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller exclusively owns the live file and descriptor.
    let matches = unsafe { (*file).FsContext2 == p.cast() && (*p).handle_initialized };
    if !matches {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: The boolean tracks initialization and caller excludes all users.
    let handle = unsafe { (*p).handle.assume_init_mut() };
    // SAFETY: Caller satisfies native close's lifetime and lock requirements.
    let (unindex, last) = unsafe { finish_native_close(table, node, file, handle, unit) }?;
    // The caller's independent node reference prevents final teardown here.
    if !last.is_null() {
        return Err(winfsp_driver::status::INTERNAL_ERROR);
    }
    // SAFETY: Handle is now closed and this descriptor has no remaining owners.
    unsafe {
        core::ptr::drop_in_place(handle);
        (*p).handle_initialized = false;
        free_file_descriptor(descriptor);
    }
    Ok(unindex)
}

/// Return a referenced volume device for a recognized owned file object.
/// Null means the object does not have this driver's node/descriptor layout.
/// The recipient owns one object reference and must call ObfDereferenceObject.
///
/// # Safety
/// `file` is a live referenced FILE_OBJECT and the caller serializes against
/// its close, and its device remains live. File contexts on this driver's file
/// devices must remain live through the call.
pub unsafe fn file_device(file: crate::wdk::PFILE_OBJECT) -> crate::wdk::PDEVICE_OBJECT {
    if file.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: Caller keeps the FILE_OBJECT and its contexts live during lookup.
    unsafe {
        let source = (*file).DeviceObject;
        if !crate::driver::owns_device(source) {
            // System MUP can own the original FILE_OBJECT. Never inspect
            // foreign device extensions or contexts to infer our volume.
            return crate::routes::lookup(file);
        }
        // A forwarded network open retains the MUP device on its FILE_OBJECT;
        // mounted disk opens may retain the virtual disk device. Control-device
        // file objects use a different FsContext2 layout and must be excluded.
        let extension = (*source)
            .DeviceExtension
            .cast::<crate::devices::Extension>();
        if extension.is_null()
            || !matches!(
                (*extension).kind,
                crate::devices::Kind::Mup
                    | crate::devices::Kind::Volume
                    | crate::devices::Kind::VirtualDisk
            )
        {
            return core::ptr::null_mut();
        }
        let node = (*file).FsContext.cast::<crate::resources::NativeFileNode>();
        let desc = (*file)
            .FsContext2
            .cast::<crate::resources::NativeDescriptor>();
        if node.is_null() && !desc.is_null() {
            // Empty-name volume opens store a referenced volume device in
            // FsContext2. Their source device was checked above, and that
            // reference remains held until dispatch_close.
            let volume_device = desc.cast::<crate::wdk::DEVICE_OBJECT>();
            if crate::driver::owns_device(volume_device) {
                let ext = (*volume_device)
                    .DeviceExtension
                    .cast::<crate::devices::Extension>();
                if !ext.is_null() && (*ext).kind == crate::devices::Kind::Volume {
                    crate::wdk::ObfReferenceObject(volume_device.cast());
                    return volume_device;
                }
            }
            return core::ptr::null_mut();
        }
        if node.is_null() || desc.is_null() {
            return core::ptr::null_mut();
        }
        let header =
            core::ptr::addr_of!((*node).header).cast::<crate::wdk::FSRTL_COMMON_FCB_HEADER>();
        if (*header).NodeTypeCode != 0x425a
            || (*header).NodeByteSize != core::mem::size_of::<OwnedFileNode>() as i16
            || !(*desc).references_node(node)
        {
            return core::ptr::null_mut();
        }
        let device = (*node.cast::<OwnedFileNode>()).device;
        if !device.is_null() {
            crate::wdk::ObfReferenceObject(device.cast());
        }
        device
    }
}

/// Post the detached best-effort close request through the native transport.
/// Success hands the IRP to transport and the dispatch routine must return
/// STATUS_PENDING. A failure leaves the IRP owned by the caller.
///
/// # Safety
/// The volume, queue, device and IRP are live; IRP slot 2 is initialized and
/// exclusively owned, with all prior file-object teardown already completed.
/// Caller runs at PASSIVE_LEVEL and holds a temporary volume reference.
pub unsafe fn post_close(
    volume: *mut crate::volume::Volume,
    device: crate::wdk::PDEVICE_OBJECT,
    irp: crate::wdk::PIRP,
    contexts: (u64, u64),
    expires: u64,
) -> Result<(), Status> {
    if volume.is_null() || device.is_null() || irp.is_null() {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: Caller holds the volume live until this rundown acquire returns.
    let _reference =
        unsafe { crate::volume::reference(volume) }.ok_or(winfsp_driver::status::CANCELLED)?;
    let operation = CloseOperation {
        node_context: contexts.0,
        handle_context: contexts.1,
    };
    // SAFETY: Caller owns the initialized transport slot and live queue.
    unsafe {
        crate::transport::post(
            device,
            (*volume).queue.as_mut_ptr(),
            irp,
            operation,
            expires,
            true,
        )
    }
    .map_err(|(status, _)| status)
}

/// Close an already-cleaned file object and post its best-effort close record.
///
/// # Safety
/// Volume, device and IRP are live; the dispatch scope owns the IRP and holds
/// a volume rundown reference. The file and descriptor cannot close in parallel.
pub unsafe fn dispatch_close(
    volume: *mut crate::volume::Volume,
    device: crate::wdk::PDEVICE_OBJECT,
    irp: crate::wdk::PIRP,
) -> (Status, usize) {
    use crate::wdk::*;
    // SAFETY: caller supplies a live IRP in a fresh dispatch scope.
    unsafe {
        let stack = crate::dispatch::stack(irp);
        if stack.is_null() {
            return (INVALID_PARAMETER, 0);
        }
        let file = (*stack).FileObject;
        if file.is_null() {
            return (SUCCESS, 0);
        }
        if (*volume).network {
            crate::routes::unbind(file);
        }
        if (*file).FsContext.is_null() {
            if (*file).FsContext2 == device.cast() {
                (*file).FsContext2 = core::ptr::null_mut();
                ObfDereferenceObject(device.cast());
                crate::volume::release_open_reference(volume);
            }
            return (SUCCESS, 0);
        }
        let native = (*file).FsContext.cast::<crate::resources::NativeFileNode>();
        let header = core::ptr::addr_of!((*native).header).cast::<FSRTL_COMMON_FCB_HEADER>();
        if (*header).NodeTypeCode != 0x425a
            || (*header).NodeByteSize != core::mem::size_of::<OwnedFileNode>() as i16
        {
            return (SUCCESS, 0);
        }
        let desc = (*file).FsContext2.cast::<OwnedFileDescriptor>();
        if desc.is_null()
            || (*desc).volume.as_ptr() != volume
            || !(*desc).native.references_node(native)
        {
            return (INVALID_PARAMETER, 0);
        }
        if (*file).Flags & FO_CLEANUP_COMPLETE == 0 || !(*desc).handle_initialized {
            return (INVALID_PARAMETER, 0);
        }
        if !crate::resources::reference(native) {
            return (winfsp_driver::status::INSUFFICIENT_RESOURCES, 0);
        }
        if !crate::resources::acquire(native, crate::resources::FULL, true, true) {
            if crate::resources::dereference(native) {
                free_file_node(core::ptr::NonNull::new_unchecked(native.cast()));
            }
            return (Status(0xc00000d8), 0);
        }
        let contexts = ((*desc).native.user_context, (*desc).native.user_context2);
        let bytes = (*volume).params.bytes();
        let sector = u16::from_le_bytes([bytes[2], bytes[3]]) as u64;
        let per = u16::from_le_bytes([bytes[4], bytes[5]]) as u64;
        let unit = sector * per;
        let name = core::ptr::addr_of!((*native.cast::<OwnedFileNode>()).name);
        let close = finish_owned_close(
            (*volume).files.as_mut_ptr(),
            native,
            file,
            core::ptr::NonNull::new_unchecked(desc),
            unit,
        );
        if let Ok(true) = close {
            let _ = unpublish_node((*volume).files.as_mut_ptr(), name, native);
        }
        crate::resources::release(native, crate::resources::FULL);
        if crate::resources::dereference(native) {
            free_file_node(core::ptr::NonNull::new_unchecked(native.cast()));
        }
        if let Err(status) = close {
            return (status, 0);
        }
        let mut qpc = 0u64;
        let expiration = KeQueryInterruptTimePrecise(&mut qpc)
            .saturating_add(((*volume).params.timeout_ms() as u64) * 10_000);
        match post_close(volume, device, irp, contexts, expiration) {
            Ok(()) => (winfsp_driver::status::PENDING, 0),
            Err(_) => (SUCCESS, 0),
        }
    }
}

unsafe extern "C" {
    static SeTokenObjectType: *mut crate::wdk::POBJECT_TYPE;
}
/// A filesystem-process impersonation-token handle retained through completion.
pub struct CapturedToken {
    handle: crate::wdk::HANDLE,
    process: crate::wdk::PEPROCESS,
    encoded: u64,
}
impl CapturedToken {
    /// Duplicate the captured subject into the current filesystem process.
    ///
    /// # Safety
    /// `subject` remains valid through duplication. The current process is the
    /// filesystem process, and capture and drop both run at PASSIVE_LEVEL.
    pub unsafe fn from_subject(
        subject: *mut crate::wdk::SECURITY_SUBJECT_CONTEXT,
        requestor_pid: u32,
    ) -> Result<Self, Status> {
        use crate::wdk::*;
        if subject.is_null() {
            return Err(INVALID_PARAMETER);
        }
        // SAFETY: Both WDK structs are zero-valid before their initialization.
        let mut qos: SECURITY_QUALITY_OF_SERVICE = unsafe { core::mem::zeroed() };
        // SAFETY: WDK writes the complete client context on success.
        let mut client: _SECURITY_CLIENT_CONTEXT = unsafe { core::mem::zeroed() };
        qos.Length = core::mem::size_of::<SECURITY_QUALITY_OF_SERVICE>() as u32;
        qos.ImpersonationLevel = _SECURITY_IMPERSONATION_LEVEL_SecurityIdentification;
        qos.ContextTrackingMode = 0;
        qos.EffectiveOnly = 0;
        // SAFETY: Subject is live and protected by the WDK subject lock.
        let code = unsafe {
            SeLockSubjectContext(subject);
            let code = SeCreateClientSecurityFromSubjectContext(subject, &mut qos, 0, &mut client);
            SeUnlockSubjectContext(subject);
            code
        };
        if code < 0 {
            return Err(Status(code as u32));
        }
        let mut handle: HANDLE = core::ptr::null_mut();
        // SAFETY: The client context owns a token through ObOpenObjectByPointer.
        let code = unsafe {
            let typ = *SeTokenObjectType;
            let result = ObOpenObjectByPointer(
                client.ClientToken.cast(),
                0,
                core::ptr::null_mut(),
                8,
                typ,
                1,
                &mut handle,
            );
            SeDeleteClientSecurity(&mut client);
            result
        };
        if code < 0 {
            return Err(Status(code as u32));
        }
        if handle.is_null() || handle.addr() > u32::MAX as usize {
            if !handle.is_null() {
                // SAFETY: Handle was opened in this current process.
                unsafe { ObCloseHandle(handle, 1) };
            }
            return Err(winfsp_driver::status::INTERNAL_ERROR);
        }
        // SAFETY: The current process is live and is referenced until Drop.
        let process = unsafe {
            let p = IoGetCurrentProcess();
            ObfReferenceObject(p.cast());
            p
        };
        Ok(Self {
            handle,
            process,
            encoded: ((requestor_pid as u64) << 32) | handle.addr() as u64,
        })
    }
    pub fn wire(&self) -> u64 {
        self.encoded
    }
}
impl Drop for CapturedToken {
    fn drop(&mut self) {
        use crate::wdk::*;
        // SAFETY: Capture retained the process and handle. Transport finalizes
        // operation state at PASSIVE_LEVEL, including after cancellation.
        unsafe {
            let current = IoGetCurrentProcess();
            if current == self.process {
                ObCloseHandle(self.handle, 1);
            } else {
                let mut state: KAPC_STATE = core::mem::zeroed();
                KeStackAttachProcess(self.process.cast(), &mut state);
                ObCloseHandle(self.handle, 1);
                KeUnstackDetachProcess(&mut state);
            }
            ObfDereferenceObject(self.process.cast());
        }
    }
}

#[derive(Clone, Copy)]
struct CleanupFacts {
    modified: bool,
    attributes: bool,
    access: bool,
    write: bool,
    change: bool,
    security: bool,
    metadata: bool,
}
fn cleanup_request_flags(c: winfsp_driver::nodes::Cleanup, f: CleanupFacts) -> u32 {
    (c.delete as u32)
        | ((c.truncate.is_some() as u32) << 1)
        | (((f.modified || f.security) && !f.attributes) as u32) << 2
        | ((!f.access as u32) << 3)
        | (((f.modified && !f.write) as u32) << 4)
        | ((((f.modified || f.metadata) && !f.change) as u32) << 5)
}

#[cfg(not(test))]
struct CleanupOperation {
    volume: *mut crate::volume::Volume,
    node: *mut crate::resources::NativeFileNode,
    descriptor: *mut OwnedFileDescriptor,
    file: crate::wdk::PFILE_OBJECT,
    irp: crate::wdk::PIRP,
    contexts: (u64, u64),
    flags: u32,
    unit: u64,
    flush_and_purge: bool,
    notify_completion: bool,
    owner: bool,
}
#[cfg(not(test))]
impl CleanupOperation {
    /// Finish local cleanup even when transport is cancelled or cannot post.
    unsafe fn complete_local(&mut self) -> Result<(), Status> {
        use crate::wdk::*;
        // SAFETY: Transport owns the live IRP and transferred resource grants;
        // descriptor and file remain live until the IRP is completed.
        unsafe {
            if !self.owner {
                return Err(INVALID_PARAMETER);
            }
            if self.notify_completion {
                let (mut filter, mut action) = if self.flags & 1 != 0 {
                    (
                        if (*self.node).is_directory {
                            FILE_NOTIFY_CHANGE_DIR_NAME
                        } else {
                            FILE_NOTIFY_CHANGE_FILE_NAME
                        },
                        FILE_ACTION_REMOVED,
                    )
                } else if (*self.node.cast::<OwnedFileNode>()).posix_deleted {
                    (0, 0)
                } else {
                    (
                        if self.flags & 4 != 0 {
                            FILE_NOTIFY_CHANGE_ATTRIBUTES
                        } else {
                            0
                        } | if self.flags & 16 != 0 {
                            FILE_NOTIFY_CHANGE_LAST_WRITE
                        } else {
                            0
                        },
                        FILE_ACTION_MODIFIED,
                    )
                };
                if !(*self.node).main_file.is_null() {
                    (filter, action) = crate::resources::stream_notification(filter, action);
                }
                if filter != 0 {
                    let name = core::ptr::addr_of_mut!((*self.node.cast::<OwnedFileNode>()).name);
                    let chars =
                        core::slice::from_raw_parts((*name).Buffer, (*name).Length as usize / 2);
                    let offset = chars
                        .iter()
                        .rposition(|&c| c == b'\\' as u16)
                        .map_or(chars.len(), |i| i + 1)
                        * 2;
                    let _ = crate::resources::report_change(
                        (*self.volume).notify.as_mut_ptr(),
                        name,
                        offset as u16,
                        filter,
                        action,
                    );
                }
            }
            crate::resources::release_owner(self.node, crate::resources::PAGING, self.irp.cast());
            let handle = (*self.descriptor).handle.assume_init_mut();
            let result = finish_native_cleanup(
                (*self.volume).files.as_mut_ptr(),
                self.node,
                self.file,
                handle,
                self.flags & 1 != 0,
                self.unit,
            );
            if result.is_ok() && self.flags & 1 != 0 {
                detach_file_and_streams((*self.volume).files.as_mut_ptr(), self.node);
            }
            if let Ok(cleanup) = result {
                let mut size: LARGE_INTEGER = core::mem::zeroed();
                let truncate = if self.flush_and_purge && cleanup.last_handle {
                    size.QuadPart = 0;
                    core::ptr::addr_of_mut!(size)
                } else if let Some(n) = cleanup.truncate {
                    size.QuadPart = n as i64;
                    core::ptr::addr_of_mut!(size)
                } else {
                    core::ptr::null_mut()
                };
                CcUninitializeCacheMap(self.file, truncate, core::ptr::null_mut());
                let _ = crate::resources::check_oplock(
                    self.node,
                    self.irp,
                    0,
                    core::ptr::null_mut(),
                    None,
                    None,
                );
                (*self.file).Flags |= FO_CLEANUP_COMPLETE;
            }
            crate::resources::release_owner(self.node, crate::resources::MAIN, self.irp.cast());
            self.owner = false;
            // A stream's main handle is no longer needed after cleanup. Its
            // preallocated worker closes it without blocking this dispatcher.
            drop((*self.descriptor).main_open.take());
            result.map(|_| ())
        }
    }
}
#[cfg(not(test))]
impl Drop for CleanupOperation {
    fn drop(&mut self) {
        // SAFETY: the operation owns its node reference; on a failed handoff it
        // also retains any transferred resource grant until explicitly released.
        unsafe {
            if self.owner {
                crate::resources::release_owner(self.node, crate::resources::FULL, self.irp.cast());
                self.owner = false;
            }
            if crate::resources::dereference(self.node) {
                free_file_node(core::ptr::NonNull::new_unchecked(self.node.cast()));
            }
        }
    }
}
// SAFETY: The operation owns the node reference and transferred resource grant;
// transport retains the IRP, descriptor and volume until finish returns.
#[cfg(not(test))]
unsafe impl crate::transport::Operation for CleanupOperation {
    unsafe fn encode(
        &mut self,
        _irp: crate::wdk::PIRP,
        hint: core::num::NonZeroU64,
        out: &mut [u8],
    ) -> Result<usize, Status> {
        // SAFETY: the resource grant and node reference protect the name.
        let name = unsafe {
            if self.flags & 1 == 0 {
                &[][..]
            } else {
                let n = &(*self.node.cast::<OwnedFileNode>()).name;
                if n.Buffer.is_null() || (n.MaximumLength as usize) < n.Length as usize + 2 {
                    return Err(INVALID_PARAMETER);
                }
                core::slice::from_raw_parts(n.Buffer.cast::<u8>(), n.Length as usize + 2)
            }
        };
        let mut req = ops::RequestBuilder::new(out, ops::CLEANUP, hint)?;
        req.contexts(self.contexts.0, self.contexts.1)
            .cleanup(self.flags, name)?;
        Ok(req.finish().len())
    }
    unsafe fn finish(
        &mut self,
        _irp: crate::wdk::PIRP,
        result: Result<&winfsp_driver::wire::Reply<'_>, Status>,
    ) -> (Status, usize) {
        let received = match result {
            Ok(reply) if reply.kind == ops::CLEANUP => SUCCESS,
            Ok(_) => winfsp_driver::status::INTERNAL_ERROR,
            Err(status) => status,
        };
        self.notify_completion = result.is_ok() && received == SUCCESS;
        // SAFETY: transport transferred the exclusive IRP and resource grant.
        let local = unsafe { self.complete_local() };
        // CLEANUP is best effort: a stopped user-mode queue must not turn an
        // otherwise completed local cleanup into a failed close operation.
        (local.err().unwrap_or(SUCCESS), 0)
    }
}

/// Dispatch IRP_MJ_CLEANUP. Cleanup requests are best effort, but node, cache,
/// watch and lock teardown also runs if queuing fails or the IRP is cancelled.
///
/// # Safety
/// This is a fresh cleanup IRP for this live volume, with a caller-held volume
/// rundown reference. Execution is at PASSIVE_LEVEL inside a dispatch scope.
#[cfg(not(test))]
pub unsafe fn dispatch_cleanup(
    volume: *mut crate::volume::Volume,
    device: crate::wdk::PDEVICE_OBJECT,
    irp: crate::wdk::PIRP,
) -> (Status, usize) {
    use crate::{transport::Operation, wdk::*};
    if volume.is_null() || device.is_null() || irp.is_null() {
        return (INVALID_PARAMETER, 0);
    }
    // SAFETY: The caller supplies a live IRP, volume and device at PASSIVE_LEVEL.
    unsafe {
        let stack = crate::dispatch::stack(irp);
        if stack.is_null() || (*stack).MajorFunction != 18 {
            return (INVALID_PARAMETER, 0);
        }
        let file = (*stack).FileObject;
        if file.is_null() || (*file).FsContext.is_null() {
            return (SUCCESS, 0);
        }
        let node = (*file).FsContext.cast::<crate::resources::NativeFileNode>();
        let common = core::ptr::addr_of!((*node).header).cast::<FSRTL_COMMON_FCB_HEADER>();
        if (*common).NodeTypeCode != 0x425a
            || (*common).NodeByteSize != core::mem::size_of::<OwnedFileNode>() as i16
        {
            return (SUCCESS, 0);
        }
        let desc = (*file).FsContext2.cast::<OwnedFileDescriptor>();
        if desc.is_null()
            || (*desc).volume.as_ptr() != volume
            || !(*desc).native.references_node(node)
            || !(*desc).handle_initialized
        {
            return (INVALID_PARAMETER, 0);
        }
        let bytes = (*volume).params.bytes();
        let unit = u16::from_le_bytes([bytes[2], bytes[3]]) as u64
            * u16::from_le_bytes([bytes[4], bytes[5]]) as u64;
        if unit == 0 {
            return (INVALID_PARAMETER, 0);
        }
        if !crate::resources::reference(node) {
            return (winfsp_driver::status::INSUFFICIENT_RESOURCES, 0);
        }
        if !crate::resources::acquire(node, crate::resources::FULL, true, true) {
            if crate::resources::dereference(node) {
                free_file_node(core::ptr::NonNull::new_unchecked(node.cast()));
            }
            return (Status(0xc00000d8), 0);
        }
        let handle = (*desc).handle.assume_init_ref();
        let owned = node.cast::<OwnedFileNode>();
        let cleanup = match begin_native_cleanup(
            (*volume).files.as_mut_ptr(),
            node,
            handle,
            (*desc).posix_delete,
            (*owned).posix_deleted,
        ) {
            Ok(value) => value,
            Err(error) => {
                crate::resources::release(node, crate::resources::FULL);
                if crate::resources::dereference(node) {
                    free_file_node(core::ptr::NonNull::new_unchecked(owned));
                }
                return (error, 0);
            }
        };
        if (*desc).posix_delete && !(*owned).posix_deleted {
            (*owned).posix_deleted = true;
        }
        let facts = CleanupFacts {
            modified: (*file).Flags & FO_FILE_MODIFIED != 0,
            attributes: (*desc).did_set_attributes,
            access: (*desc).did_set_access_time,
            write: (*desc).did_set_write_time,
            change: (*desc).did_set_change_time,
            security: (*desc).did_set_security,
            metadata: (*desc).did_set_metadata,
        };
        let flags = cleanup_request_flags(cleanup, facts);
        if (*node).is_directory {
            if cleanup.delete {
                let _ =
                    crate::resources::notify_delete_pending((*volume).notify.as_mut_ptr(), node);
            }
            crate::resources::cleanup_notify((*volume).notify.as_mut_ptr(), desc.cast());
        }
        FsRtlFastUnlockAll(
            core::ptr::addr_of_mut!((*node).file_lock),
            file,
            IoGetRequestorProcess(irp),
            node.cast(),
        );
        let volume_flags = u32::from_le_bytes(bytes[36..40].try_into().unwrap());
        let flush_and_purge = volume_flags & (1 << 14) != 0;
        if flush_and_purge
            && cleanup.last_handle
            && !cleanup.delete
            && !(*file).SectionObjectPointer.is_null()
        {
            let mut io: IO_STATUS_BLOCK = core::mem::zeroed();
            let _ = crate::seh::guarded::CcFlushCache(
                (*file).SectionObjectPointer,
                core::ptr::null_mut(),
                0,
                &mut io,
            );
        }
        let contexts = ((*desc).native.user_context, (*desc).native.user_context2);
        crate::resources::set_owner(node, crate::resources::FULL, irp.cast());
        let mut operation = CleanupOperation {
            volume,
            node,
            descriptor: desc,
            file,
            irp,
            contexts,
            flags,
            unit,
            flush_and_purge,
            notify_completion: false,
            owner: true,
        };
        let should_post = flags & (1 | 2 | 4 | 16 | 32) != 0 || volume_flags & (1 << 10) == 0;
        if !should_post {
            let result = operation.complete_local();
            drop(operation);
            return (result.err().unwrap_or(SUCCESS), 0);
        }
        let mut qpc = 0u64;
        let expires = KeQueryInterruptTimePrecise(&mut qpc)
            .saturating_add((*volume).params.timeout_ms() as u64 * 10_000);
        match crate::transport::post(
            device,
            (*volume).queue.as_mut_ptr(),
            irp,
            operation,
            expires,
            true,
        ) {
            Ok(()) => (winfsp_driver::status::PENDING, 0),
            Err((_, mut state)) => {
                let (status, information) = state.finish(irp, Err(SUCCESS));
                drop(state);
                (status, information)
            }
        }
    }
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;
    #[test]
    fn cleanup_flags_respect_explicit_metadata_updates() {
        let state = winfsp_driver::nodes::Cleanup {
            delete: false,
            truncate: Some(100),
            last_handle: true,
        };
        let facts = CleanupFacts {
            modified: true,
            attributes: false,
            access: false,
            write: false,
            change: false,
            security: false,
            metadata: false,
        };
        assert_eq!(cleanup_request_flags(state, facts), 2 | 4 | 8 | 16 | 32);
        let facts = CleanupFacts {
            attributes: true,
            access: true,
            write: true,
            change: true,
            ..facts
        };
        assert_eq!(cleanup_request_flags(state, facts), 2);
        let state = winfsp_driver::nodes::Cleanup {
            delete: true,
            truncate: None,
            last_handle: true,
        };
        assert_eq!(cleanup_request_flags(state, facts), 1);
    }
}

/// Resolve a stream's main file from the live table and attach its reference.
/// Call before acquiring the candidate's resources or publishing the stream:
/// stream resource operations use the main node's locks. Missing main files
/// require the caller to open the main file and retry, as WinFsp does.
///
/// # Safety
/// Table and candidate are live; caller exclusively owns the unpublished,
/// unlocked candidate and serializes name resolution against rename. The
/// candidate and resolved main must be OwnedFileNode allocations.
pub unsafe fn link_stream_from_table(
    table: *mut crate::resources::NativeContextTable,
    candidate: core::ptr::NonNull<OwnedFileNode>,
    colon_offset: u16,
) -> Result<(), Status> {
    if table.is_null() || colon_offset == 0 || !colon_offset.is_multiple_of(2) {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: caller exclusively owns the unpublished candidate and its name.
    unsafe {
        let stream = candidate.as_ptr();
        let name = &(*stream).name;
        if name.Buffer.is_null()
            || colon_offset >= name.Length
            || *name.Buffer.add(colon_offset as usize / 2) != b':' as u16
        {
            return Err(INVALID_PARAMETER);
        }
        let main_name = crate::wdk::UNICODE_STRING {
            Length: colon_offset,
            MaximumLength: colon_offset,
            Buffer: name.Buffer,
        };
        let main = crate::resources::lookup_context(table, &main_name);
        let Some(main) = core::ptr::NonNull::new(main) else {
            return Err(Status(0xc0000034));
        };
        let main_owner = main.cast::<OwnedFileNode>();
        let result = if (*main_owner.as_ptr()).volume.as_ptr() != (*stream).volume.as_ptr() {
            Err(INVALID_PARAMETER)
        } else {
            link_named_stream(candidate, main_owner)
        };
        if crate::resources::dereference(main.as_ptr()) {
            free_file_node(main_owner);
        }
        result
    }
}

/// Detach a deleted node and its named streams in one table critical section.
/// Releases transferred table references only after leaving the table lock.
///
/// # Safety
/// The table and node are live; caller holds the node's main resource
/// exclusively. Rename holds the same resource while changing this node's
/// name, and the table lock serializes publication and stream detachment.
/// Every table entry is an OwnedFileNode and can be linked while detached.
pub unsafe fn detach_file_and_streams(
    table: *mut crate::resources::NativeContextTable,
    node: *mut crate::resources::NativeFileNode,
) -> usize {
    if table.is_null() || node.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees node lifetime and context-table synchronization.
    unsafe {
        let owner = node.cast::<OwnedFileNode>();
        let name = core::ptr::addr_of!((*owner).name);
        let include_streams = (*node).main_file.is_null();
        let mut head: *mut OwnedFileNode = core::ptr::null_mut();
        let count = crate::resources::detach_node_and_streams(
            table,
            name,
            node,
            include_streams,
            |detached| {
                let entry = detached.cast::<OwnedFileNode>();
                let mut seen = head;
                while !seen.is_null() {
                    if seen == entry {
                        // Keep every transferred table reference until after
                        // the table lock is released, including duplicate slots.
                        (*entry).detached_refs += 1;
                        return;
                    }
                    seen = (*seen).detached_next;
                }
                (*entry).detached_next = head;
                (*entry).detached_refs = 1;
                head = entry;
            },
        );
        while !head.is_null() {
            let current = head;
            head = (*current).detached_next;
            (*current).detached_next = core::ptr::null_mut();
            let references = (*current).detached_refs;
            (*current).detached_refs = 0;
            for _ in 0..references {
                if crate::resources::dereference(core::ptr::addr_of_mut!((*current).native)) {
                    free_file_node(core::ptr::NonNull::new_unchecked(current));
                    break;
                }
            }
        }
        count
    }
}

unsafe extern "C" {
    static IoFileObjectType: *mut crate::wdk::POBJECT_TYPE;
}
const MAIN_FILE_TAG: u32 = u32::from_le_bytes(*b"mFsW");
pub(crate) const MAIN_FILE_ECP: crate::wdk::GUID = crate::wdk::GUID {
    Data1: 0x904862b4,
    Data2: 0xeb3f,
    Data3: 0x461e,
    Data4: [0xac, 0xb2, 0x4d, 0xf2, 0xb3, 0xfc, 0x89, 0x8b],
};
/// A successful result transfers both the kernel handle and a referenced file
/// object to the callback. The callback owns their eventual release.
#[repr(C)]
pub struct MainFileOpenResult {
    pub status: Status,
    pub handle: crate::wdk::HANDLE,
    pub file: crate::wdk::PFILE_OBJECT,
    close: *mut MainCloseWork,
}
pub type MainFileOpenCallback = unsafe extern "C" fn(*mut core::ffi::c_void, MainFileOpenResult);
#[repr(C)]
struct MainCloseWork {
    work: crate::wdk::PIO_WORKITEM,
    _volume: crate::volume::Reference,
    handle: crate::wdk::HANDLE,
    file: crate::wdk::PFILE_OBJECT,
}
impl Drop for MainFileOpenResult {
    fn drop(&mut self) {
        if self.close.is_null() {
            return;
        }
        // SAFETY: A successful result exclusively owns its preallocated work
        // item, kernel handle, file reference and volume rundown guard.
        unsafe {
            let close = core::mem::replace(&mut self.close, core::ptr::null_mut());
            crate::wdk::IoQueueWorkItem(
                (*close).work,
                Some(main_file_close_worker),
                crate::wdk::_WORK_QUEUE_TYPE_DelayedWorkQueue,
                close.cast(),
            );
        }
    }
}
unsafe extern "C" fn main_file_close_worker(
    _: crate::wdk::PDEVICE_OBJECT,
    context: crate::wdk::PVOID,
) {
    // SAFETY: the queued work item uniquely owns all fields until this callback.
    unsafe {
        let p = context.cast::<MainCloseWork>();
        crate::wdk::ObfDereferenceObject((*p).file.cast());
        crate::wdk::ObCloseHandle((*p).handle, 0);
        crate::wdk::IoFreeWorkItem((*p).work);
        core::ptr::drop_in_place(p);
        crate::wdk::ExFreePoolWithTag(p.cast(), MAIN_FILE_TAG);
    }
}
#[repr(C)]
struct MainFileWork {
    work: crate::wdk::PIO_WORKITEM,
    volume: Option<crate::volume::Reference>,
    device: crate::wdk::PDEVICE_OBJECT,
    device_hint: crate::wdk::PDEVICE_OBJECT,
    name: crate::wdk::UNICODE_STRING,
    name_buffer: *mut u8,
    security: *mut u8,
    client: crate::wdk::_SECURITY_CLIENT_CONTEXT,
    case_sensitive: bool,
    attributes: u32,
    disposition: u32,
    callback: MainFileOpenCallback,
    context: *mut core::ffi::c_void,
}

/// Queue the required main-file open on a system worker rather than waiting on
/// a filesystem dispatcher thread. The worker impersonates the captured
/// requestor subject and invokes `callback` exactly once after reverting.
///
/// # Safety
/// The pending stream IRP pins the original file device until callback.
/// Volume/device and subject remain live during capture; main_name and the
/// optional self-relative security descriptor are resident. Callback context
/// remains valid until callback; the callback must handle cancellation and
/// close/dereference both successful result objects. Call at PASSIVE_LEVEL.
#[allow(clippy::too_many_arguments)]
pub unsafe fn queue_stream_main_open(
    volume: *mut crate::volume::Volume,
    device: crate::wdk::PDEVICE_OBJECT,
    file_device_hint: crate::wdk::PDEVICE_OBJECT,
    subject: *mut crate::wdk::SECURITY_SUBJECT_CONTEXT,
    main_name: &[u16],
    security: Option<&[u8]>,
    case_sensitive: bool,
    attributes: u32,
    disposition: u32,
    callback: MainFileOpenCallback,
    context: *mut core::ffi::c_void,
) -> Result<(), Status> {
    use crate::wdk::*;
    if volume.is_null()
        || device.is_null()
        || subject.is_null()
        || main_name.first() != Some(&(b'\\' as u16))
        || main_name.contains(&0)
    {
        return Err(INVALID_PARAMETER);
    }
    let disposition = match disposition {
        0 | 2 | 3 | 5 => 3,
        1 | 4 => 1,
        _ => return Err(INVALID_PARAMETER),
    };
    if let Some(sd) = security
        && (sd.len() > u32::MAX as usize || ops::validate_security_descriptor(sd).is_err())
    {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: caller retains the volume through rundown acquisition.
    let volume_ref =
        unsafe { crate::volume::reference(volume) }.ok_or(winfsp_driver::status::CANCELLED)?;
    // SAFETY: volume is protected by the acquired rundown reference.
    let v = unsafe { &*volume };
    let raw = &v.params.bytes()[40..424];
    let prefix_units = if v.network {
        raw.as_chunks::<2>()
            .0
            .iter()
            .position(|p| *p == [0, 0])
            .ok_or(INVALID_PARAMETER)?
    } else {
        0
    };
    let units = v
        .name_len
        .checked_add(prefix_units)
        .and_then(|n| n.checked_add(main_name.len()))
        .ok_or(INVALID_PARAMETER)?;
    let name_bytes = units
        .checked_mul(2)
        .filter(|n| *n <= u16::MAX as usize)
        .ok_or(INVALID_PARAMETER)?;
    let sd_len = security.map_or(0, |s| s.len());
    let security_offset = name_bytes.checked_add(5).ok_or(INVALID_PARAMETER)? & !3;
    let allocation = security_offset
        .checked_add(sd_len)
        .ok_or(INVALID_PARAMETER)?;
    // SAFETY: WDK returns pinned nonpaged storage or null.
    let buffer =
        unsafe { ExAllocatePool2(NONPAGED_POOL, allocation as u64, MAIN_FILE_TAG) }.cast::<u8>();
    if buffer.is_null() {
        return Err(winfsp_driver::status::INSUFFICIENT_RESOURCES);
    }
    if let Some(sd) = security {
        // SAFETY: pool storage is aligned; the descriptor copy fits at the
        // precomputed aligned offset and is exclusively owned here.
        let valid = unsafe {
            let aligned = buffer.add(security_offset);
            core::ptr::copy_nonoverlapping(sd.as_ptr(), aligned, sd.len());
            RtlValidRelativeSecurityDescriptor(aligned.cast(), sd.len() as u32, 0) != 0
        };
        if !valid {
            // SAFETY: the buffer is unpublished and exclusively owned.
            unsafe { ExFreePoolWithTag(buffer.cast(), MAIN_FILE_TAG) };
            return Err(INVALID_PARAMETER);
        }
    }
    // SAFETY: Work item allocation references this live device object.
    let work = unsafe { IoAllocateWorkItem(device) };
    if work.is_null() {
        // SAFETY: The unpublished buffer is exclusively owned here.
        unsafe { ExFreePoolWithTag(buffer.cast(), MAIN_FILE_TAG) };
        return Err(winfsp_driver::status::INSUFFICIENT_RESOURCES);
    }
    // SAFETY: WDK allocates the pinned work state.
    let p = unsafe {
        ExAllocatePool2(
            NONPAGED_POOL,
            core::mem::size_of::<MainFileWork>() as u64,
            MAIN_FILE_TAG,
        )
    }
    .cast::<MainFileWork>();
    if p.is_null() {
        // SAFETY: The unpublished work item and buffer remain exclusively owned.
        unsafe {
            IoFreeWorkItem(work);
            ExFreePoolWithTag(buffer.cast(), MAIN_FILE_TAG)
        };
        return Err(winfsp_driver::status::INSUFFICIENT_RESOURCES);
    }
    // SAFETY: Plain WDK structures are zero-valid prior to initialization.
    let mut client: _SECURITY_CLIENT_CONTEXT = unsafe { core::mem::zeroed() };
    // SAFETY: WDK structure has zero-valid fields.
    let mut qos: SECURITY_QUALITY_OF_SERVICE = unsafe { core::mem::zeroed() };
    qos.Length = core::mem::size_of::<SECURITY_QUALITY_OF_SERVICE>() as u32;
    qos.ImpersonationLevel = _SECURITY_IMPERSONATION_LEVEL_SecurityImpersonation;
    // SAFETY: caller supplies a live captured subject; lock protects duplication.
    let status = unsafe {
        SeLockSubjectContext(subject);
        let x = SeCreateClientSecurityFromSubjectContext(subject, &mut qos, 0, &mut client);
        SeUnlockSubjectContext(subject);
        x
    };
    if status < 0 {
        // SAFETY: None of the three allocations has been published.
        unsafe {
            ExFreePoolWithTag(p.cast(), MAIN_FILE_TAG);
            IoFreeWorkItem(work);
            ExFreePoolWithTag(buffer.cast(), MAIN_FILE_TAG)
        };
        return Err(Status(status as u32));
    }
    // SAFETY: all copied portions fit in the separately allocated buffer.
    unsafe {
        let out = buffer.cast::<u16>();
        core::ptr::copy_nonoverlapping(v.name.as_ptr(), out, v.name_len);
        for i in 0..prefix_units {
            *out.add(v.name_len + i) = u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
        }
        core::ptr::copy_nonoverlapping(
            main_name.as_ptr(),
            out.add(v.name_len + prefix_units),
            main_name.len(),
        );
        *out.add(units) = 0;
        let security_ptr = if security.is_some() {
            buffer.add(security_offset)
        } else {
            core::ptr::null_mut()
        };
        p.write(MainFileWork {
            work,
            volume: Some(volume_ref),
            device,
            // Network paths start at MUP. Its device stack is different from
            // the private volume that ultimately receives the forwarded IRP.
            device_hint: if v.network { file_device_hint } else { device },
            name: UNICODE_STRING {
                Length: name_bytes as u16,
                MaximumLength: name_bytes as u16,
                Buffer: out,
            },
            name_buffer: buffer,
            security: security_ptr,
            client,
            case_sensitive,
            attributes,
            disposition,
            callback,
            context,
        });
        IoQueueWorkItem(
            work,
            Some(main_file_worker),
            _WORK_QUEUE_TYPE_DelayedWorkQueue,
            p.cast(),
        );
    }
    Ok(())
}

unsafe extern "C" fn main_file_worker(
    _device: crate::wdk::PDEVICE_OBJECT,
    context: crate::wdk::PVOID,
) {
    // SAFETY: IoQueueWorkItem invokes this exactly once for the pinned work item.
    unsafe {
        let work = context.cast::<MainFileWork>();
        let result = run_main_file_open(work);
        crate::wdk::SeDeleteClientSecurity(core::ptr::addr_of_mut!((*work).client));
        crate::wdk::ExFreePoolWithTag((*work).name_buffer.cast(), MAIN_FILE_TAG);
        crate::wdk::IoFreeWorkItem((*work).work);
        let callback = (*work).callback;
        let context = (*work).context;
        callback(context, result);
        core::ptr::drop_in_place(work);
        crate::wdk::ExFreePoolWithTag(work.cast(), MAIN_FILE_TAG);
    }
}
unsafe fn run_main_file_open(work: *mut MainFileWork) -> MainFileOpenResult {
    use crate::wdk::*;
    let mut result = MainFileOpenResult {
        status: winfsp_driver::status::INTERNAL_ERROR,
        handle: core::ptr::null_mut(),
        file: core::ptr::null_mut(),
        close: core::ptr::null_mut(),
    };
    // SAFETY: worker exclusively owns initialized captured state at PASSIVE_LEVEL.
    unsafe {
        let status = SeImpersonateClientEx(
            core::ptr::addr_of_mut!((*work).client),
            core::ptr::null_mut(),
        );
        if status < 0 {
            result.status = Status(status as u32);
            return result;
        }
        let mut context: _IO_DRIVER_CREATE_CONTEXT = core::mem::zeroed();
        context.Size = (core::mem::offset_of!(_IO_DRIVER_CREATE_CONTEXT, TxnParameters)
            + core::mem::size_of::<PTXN_PARAMETER_BLOCK>()) as i16;
        context.DeviceObjectHint = (*work).device_hint.cast();
        let status = FsRtlAllocateExtraCreateParameterList(
            0,
            core::ptr::addr_of_mut!(context.ExtraCreateParameter),
        );
        if status < 0 {
            PsRevertToSelf();
            result.status = Status(status as u32);
            return result;
        }
        let mut ecp: PVOID = core::ptr::null_mut();
        let status = FsRtlAllocateExtraCreateParameter(
            &MAIN_FILE_ECP,
            core::mem::size_of::<PVOID>() as u32,
            0,
            None,
            MAIN_FILE_TAG,
            &mut ecp,
        );
        if status < 0 {
            FsRtlFreeExtraCreateParameterList(context.ExtraCreateParameter);
            PsRevertToSelf();
            result.status = Status(status as u32);
            return result;
        }
        let status = FsRtlInsertExtraCreateParameter(context.ExtraCreateParameter, ecp);
        if status < 0 {
            FsRtlFreeExtraCreateParameter(ecp);
            FsRtlFreeExtraCreateParameterList(context.ExtraCreateParameter);
            PsRevertToSelf();
            result.status = Status(status as u32);
            return result;
        }
        let mut attributes: OBJECT_ATTRIBUTES = core::mem::zeroed();
        attributes.Length = core::mem::size_of::<OBJECT_ATTRIBUTES>() as u32;
        attributes.ObjectName = core::ptr::addr_of_mut!((*work).name);
        attributes.Attributes = 0x200 | 0x400 | if (*work).case_sensitive { 0 } else { 0x40 };
        attributes.SecurityDescriptor = (*work).security.cast();
        let mut iosb: IO_STATUS_BLOCK = core::mem::zeroed();
        let mut handle: HANDLE = core::ptr::null_mut();
        let status = IoCreateFileEx(
            &mut handle,
            FILE_READ_ATTRIBUTES,
            &mut attributes,
            &mut iosb,
            core::ptr::null_mut(),
            (*work).attributes,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            (*work).disposition,
            FILE_OPEN_REPARSE_POINT,
            core::ptr::null_mut(),
            0,
            _CREATE_FILE_TYPE_CreateFileTypeNone,
            core::ptr::null_mut(),
            IO_FORCE_ACCESS_CHECK,
            &mut context,
        );
        FsRtlFreeExtraCreateParameterList(context.ExtraCreateParameter);
        PsRevertToSelf();
        if status < 0 {
            result.status = Status(status as u32);
            return result;
        }
        let mut object: PVOID = core::ptr::null_mut();
        let status = ObReferenceObjectByHandle(
            handle,
            0,
            *IoFileObjectType,
            0,
            &mut object,
            core::ptr::null_mut(),
        );
        if status < 0 {
            ObCloseHandle(handle, 0);
            result.status = Status(status as u32);
            return result;
        }
        let file = object.cast::<FILE_OBJECT>();
        let found = file_device(file);
        let valid = if found.is_null() {
            false
        } else {
            let node = (*file).FsContext.cast::<OwnedFileNode>();
            let same = found == (*work).device
                && !node.is_null()
                && (*work)
                    .volume
                    .as_ref()
                    .is_some_and(|v| (*node).volume.as_ptr() == v.as_ptr());
            ObfDereferenceObject(found.cast());
            same
        };
        if !valid {
            ObfDereferenceObject(object);
            ObCloseHandle(handle, 0);
            result.status = Status(0xc0000034);
            return result;
        }
        let close_work = IoAllocateWorkItem((*work).device);
        if close_work.is_null() {
            ObfDereferenceObject(object);
            ObCloseHandle(handle, 0);
            result.status = winfsp_driver::status::INSUFFICIENT_RESOURCES;
            return result;
        }
        let close = ExAllocatePool2(
            NONPAGED_POOL,
            core::mem::size_of::<MainCloseWork>() as u64,
            MAIN_FILE_TAG,
        )
        .cast::<MainCloseWork>();
        if close.is_null() {
            IoFreeWorkItem(close_work);
            ObfDereferenceObject(object);
            ObCloseHandle(handle, 0);
            result.status = winfsp_driver::status::INSUFFICIENT_RESOURCES;
            return result;
        }
        let Some(volume) = (*work).volume.take() else {
            ExFreePoolWithTag(close.cast(), MAIN_FILE_TAG);
            IoFreeWorkItem(close_work);
            ObfDereferenceObject(object);
            ObCloseHandle(handle, 0);
            result.status = winfsp_driver::status::INTERNAL_ERROR;
            return result;
        };
        close.write(MainCloseWork {
            work: close_work,
            _volume: volume,
            handle,
            file,
        });
        result.status = SUCCESS;
        result.handle = handle;
        result.file = file;
        result.close = close;
        result
    }
}

/// Queue release of a successful main-file open without waiting for close.
///
/// # Safety
/// The result came from one successful callback and no other thread will use
/// its file pointer after this call. The preallocated worker owns cleanup.
pub unsafe fn release_stream_main(result: MainFileOpenResult) -> Status {
    if result.status != SUCCESS || result.file.is_null() || result.handle.is_null() {
        return INVALID_PARAMETER;
    }
    drop(result);
    SUCCESS
}

#[cfg(test)]
mod security_request_tests {
    use super::*;
    use core::num::NonZeroU64;

    #[test]
    fn zero_length_probe_preserves_required_size_without_buffered_copy() {
        // SAFETY: the WDK packet has a zero-valid representation.
        let mut irp: IRP = unsafe { core::mem::zeroed() };
        irp.Flags = crate::wdk::IRP_INPUT_OPERATION | crate::wdk::IRP_DEALLOCATE_BUFFER;
        // SAFETY: the test owns this live IRP exclusively.
        let status = unsafe {
            finish_security_query(&mut irp, winfsp_driver::status::BUFFER_TOO_SMALL, 128)
        };
        assert_eq!(status, winfsp_driver::status::BUFFER_OVERFLOW);
        assert_eq!(irp.IoStatus.Information, 128);
        assert_eq!(status.information(irp.IoStatus.Information as usize), 128);
        assert_eq!(irp.Flags & crate::wdk::IRP_INPUT_OPERATION, 0);
        assert_ne!(irp.Flags & crate::wdk::IRP_DEALLOCATE_BUFFER, 0);
        irp.Flags |= crate::wdk::IRP_INPUT_OPERATION;
        // SAFETY: the test owns this live IRP exclusively.
        let status = unsafe { finish_security_query(&mut irp, SUCCESS, 96) };
        assert_eq!(status, SUCCESS);
        assert_eq!(irp.IoStatus.Information, 96);
        assert_ne!(irp.Flags & crate::wdk::IRP_INPUT_OPERATION, 0);
    }

    #[test]
    fn query_and_set_security_carry_contexts_and_relative_descriptor() {
        // SAFETY: these WDK packet types have zero-valid representations.
        let irp: IRP = unsafe { core::mem::zeroed() };
        // SAFETY: these WDK packet types have zero-valid representations.
        let mut stack: IO_STACK_LOCATION = unsafe { core::mem::zeroed() };
        let mut bytes = [0u8; 256];
        stack.MajorFunction = 20;
        // SAFETY: the packet and its selected stack member are live.
        let query =
            unsafe { prepare_query(&irp, &stack, &mut bytes, NonZeroU64::MIN, (11, 22)) }.unwrap();
        assert_eq!(
            u32::from_le_bytes(query[4..8].try_into().unwrap()),
            ops::QUERY_SECURITY
        );
        assert_eq!(u64::from_le_bytes(query[16..24].try_into().unwrap()), 11);
        assert_eq!(u64::from_le_bytes(query[24..32].try_into().unwrap()), 22);

        stack.MajorFunction = 21;
        stack.Parameters.SetSecurity.SecurityInformation = 4;
        let mut sd = [0u8; 20];
        sd[0] = 1;
        sd[2..4].copy_from_slice(&0x8004u16.to_le_bytes());
        // SAFETY: the packet and its selected stack member are live; sd is captured.
        let set = unsafe {
            prepare_set_ea_or_security(&irp, &stack, &mut bytes, NonZeroU64::MIN, (11, 22), &sd)
        }
        .unwrap();
        assert_eq!(
            u32::from_le_bytes(set[4..8].try_into().unwrap()),
            ops::SET_SECURITY
        );
        assert_eq!(u64::from_le_bytes(set[16..24].try_into().unwrap()), 11);
        assert_eq!(u64::from_le_bytes(set[24..32].try_into().unwrap()), 22);
        assert_eq!(u32::from_le_bytes(set[32..36].try_into().unwrap()), 4);
        assert_eq!(
            u16::from_le_bytes(set[38..40].try_into().unwrap()),
            sd.len() as u16
        );
        assert_eq!(&set[ops::REQUEST_HEADER..], &sd);
    }
}
