//! Synchronous Mount Manager control I/O. Call at PASSIVE_LEVEL.
use crate::wdk;
use core::{mem::size_of, ptr::null_mut};
use winfsp_driver::status::{INVALID_PARAMETER, Status};

/// Send one buffered control request to the Windows Mount Point Manager.
///
/// # Safety
/// Must run in a system-thread context at PASSIVE_LEVEL with kernel Zw calls
/// permitted. Input and output must remain valid until this function returns.
pub unsafe fn control(code: u32, input: &[u8], output: &mut [u8]) -> Result<usize, Status> {
    let input_len = u32::try_from(input.len()).map_err(|_| INVALID_PARAMETER)?;
    let output_len = u32::try_from(output.len()).map_err(|_| INVALID_PARAMETER)?;
    let mut name: [u16; 25] = [
        92, 68, 101, 118, 105, 99, 101, 92, 77, 111, 117, 110, 116, 80, 111, 105, 110, 116, 77, 97,
        110, 97, 103, 101, 114,
    ];
    let mut unicode = wdk::UNICODE_STRING {
        Length: 50,
        MaximumLength: 50,
        Buffer: name.as_mut_ptr(),
    };
    let mut attrs = wdk::_OBJECT_ATTRIBUTES {
        Length: size_of::<wdk::_OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: null_mut(),
        ObjectName: &mut unicode,
        Attributes: 0x240,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null_mut(),
    };
    let mut iosb = wdk::IO_STATUS_BLOCK {
        __bindgen_anon_1: wdk::_IO_STATUS_BLOCK__bindgen_ty_1 { Status: 0 },
        Information: 0,
    };
    let mut handle = null_mut();
    // SAFETY: attributes, status block and handle are live for this synchronous call.
    let status =
        // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
        unsafe { wdk::ZwOpenFile(&mut handle, 0xc0000000, &mut attrs, &mut iosb, 3, 0x20) };
    if status < 0 {
        return Err(Status(status as u32));
    }
    // SAFETY: the handle is open and both slices and the status block remain live.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    let status = unsafe {
        wdk::ZwDeviceIoControlFile(
            handle,
            null_mut(),
            None,
            null_mut(),
            &mut iosb,
            code,
            if input.is_empty() {
                null_mut()
            } else {
                input.as_ptr().cast_mut().cast()
            },
            input_len,
            if output.is_empty() {
                null_mut()
            } else {
                output.as_mut_ptr().cast()
            },
            output_len,
        )
    };
    // SAFETY: handle was successfully opened above and is closed exactly once.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    unsafe {
        wdk::ZwClose(handle);
    }
    if status < 0 {
        return Err(Status(status as u32));
    }
    // A synchronous handle completes the request before ZwDeviceIoControlFile returns.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    let status = unsafe { iosb.__bindgen_anon_1.Status };
    if status < 0 {
        return Err(Status(status as u32));
    }
    let information = usize::try_from(iosb.Information).map_err(|_| INVALID_PARAMETER)?;
    if information > output.len() {
        return Err(INVALID_PARAMETER);
    }
    Ok(information)
}

const fn mgr(function: u32, access: u32) -> u32 {
    (b'm' as u32) << 16 | access << 14 | function << 2
}
const QUERY_AUTO: u32 = mgr(15, 0);
const SET_AUTO: u32 = mgr(16, 3);
const ARRIVAL: u32 = mgr(11, 1);
const CREATE_POINT: u32 = mgr(0, 3);
const DIRECTORY_CREATED: u32 = mgr(6, 3);
const DIRECTORY_DELETED: u32 = mgr(7, 3);

/// Notify Mount Manager of a volume while temporarily disabling automount.
/// Scratch must have room for the two-byte length and the UTF-16LE volume name.
/// Caller must serialize automount changes with other Mount Manager operations.
///
/// # Safety
/// The same execution-context requirements as [`control`] apply.
pub unsafe fn volume_arrival(volume: &[u8], scratch: &mut [u8]) -> Result<(), Status> {
    let len = u16::try_from(volume.len()).map_err(|_| INVALID_PARAMETER)?;
    if scratch.len() < volume.len() + 2 {
        return Err(winfsp_driver::status::BUFFER_TOO_SMALL);
    }
    let mut prior = [0u8; 4];
    // SAFETY: the caller supplies the required execution context and live buffers.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    let n = unsafe { control(QUERY_AUTO, &[], &mut prior)? };
    if n < 4 {
        return Err(INVALID_PARAMETER);
    }
    // SAFETY: the caller supplies the required execution context and live buffers.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    unsafe {
        control(SET_AUTO, &[0; 4], &mut [])?;
    }
    scratch[..2].copy_from_slice(&len.to_le_bytes());
    scratch[2..2 + volume.len()].copy_from_slice(volume);
    // SAFETY: both calls use live buffers and occur in the caller's context.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    let result = unsafe { control(ARRIVAL, &scratch[..2 + volume.len()], &mut []) };
    // Restore even when arrival fails, avoiding a persistent global state change.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    let restore = unsafe { control(SET_AUTO, &prior, &mut []) };
    result?;
    restore?;
    Ok(())
}

/// Send an encoded create-drive or directory notification request.
/// The caller performs volume_arrival first on creation and owns mount tracking.
///
/// # Safety
/// The same execution-context requirements as [`control`] apply.
pub unsafe fn send_pair(
    volume: &[u8],
    point: &[u8],
    drive: bool,
    created: bool,
    scratch: &mut [u8],
) -> Result<(), Status> {
    if drive && !created {
        return Err(INVALID_PARAMETER);
    }
    let n = winfsp_driver::control::mountmgr_pair(volume, point, drive, scratch)?;
    let code = if drive {
        CREATE_POINT
    } else if created {
        DIRECTORY_CREATED
    } else {
        DIRECTORY_DELETED
    };
    // SAFETY: scratch remains live, and the caller guarantees the kernel context.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    unsafe {
        control(code, &scratch[..n], &mut [])?;
    }
    Ok(())
}

/// Delete all nonpersistent mount points for a device unique ID.
///
/// # Safety
/// The same execution-context requirements as [`control`] apply.
pub unsafe fn delete_id(id: &[u8; 16], output: &mut [u8]) -> Result<usize, Status> {
    let mut request = [0u8; 40];
    winfsp_driver::control::mountmgr_delete_id(id, &mut request)?;
    // SAFETY: both buffers remain live and caller guarantees the kernel context.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    unsafe { control(mgr(1, 3), &request, output) }
}
/// Delete the mount point associated with a drive letter.
///
/// # Safety
/// The same execution-context requirements as [`control`] apply.
pub unsafe fn delete_drive(point: &[u8], output: &mut [u8]) -> Result<usize, Status> {
    let mut request = [0u8; 52];
    winfsp_driver::control::mountmgr_delete_drive(point, &mut request)?;
    // SAFETY: both buffers remain live and caller guarantees the kernel context.
    // SAFETY: The caller guarantees valid objects, buffers, execution context and synchronization.
    unsafe { control(mgr(1, 3), &request, output) }
}
