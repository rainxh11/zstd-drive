use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_SYMLINK;
use windows_sys::Win32::{Foundation::*, Security::*};
use winfsp::{FspError, Result, filesystem::ModificationDescriptor};
use zd_core::WindowsMetadata;

pub fn modify_security(
    metadata: &mut WindowsMetadata,
    information: u32,
    modification: ModificationDescriptor,
) -> Result<()> {
    // WinFsp checks the caller's requested access before this callback.
    // The supported scope is file ownership, group and discretionary access.
    let supported = OWNER_SECURITY_INFORMATION
        | GROUP_SECURITY_INFORMATION
        | DACL_SECURITY_INFORMATION
        | PROTECTED_DACL_SECURITY_INFORMATION
        | UNPROTECTED_DACL_SECURITY_INFORMATION;
    if information & !supported != 0 {
        return Err(FspError::NTSTATUS(STATUS_NOT_SUPPORTED));
    }
    let mut output = std::ptr::null_mut();
    // SAFETY: the stored descriptor was length-validated at load or creation.
    // WinFsp owns the modification for the callback and allocates a new,
    // self-relative result. Destroy it with the matching WinFsp deleter.
    unsafe {
        let status = winfsp_sys::FspSetSecurityDescriptor(
            metadata.security.as_mut_ptr().cast(),
            information,
            modification.as_mut_ptr(),
            &mut output,
        );
        if status < 0 {
            return Err(FspError::NTSTATUS(status));
        }
        if output.is_null() {
            return Err(FspError::NTSTATUS(STATUS_INVALID_SECURITY_DESCR));
        }
        let len = GetSecurityDescriptorLength(output) as usize;
        let bytes = std::slice::from_raw_parts(output.cast::<u8>(), len).to_vec();
        // The C API takes an untyped function pointer as a discriminator.
        let creator = std::mem::transmute::<*const (), unsafe extern "C" fn() -> i32>(
            winfsp_sys::FspSetSecurityDescriptor as *const (),
        );
        winfsp_sys::FspDeleteSecurityDescriptor(output, Some(creator));
        if !zd_platform::valid_descriptor(&bytes) {
            return Err(FspError::NTSTATUS(STATUS_INVALID_SECURITY_DESCR));
        }
        metadata.security = bytes;
    }
    Ok(())
}

// REPARSE_DATA_BUFFER with the SymbolicLinkReparseBuffer union member.
// Keep one validated target on disk, never an arbitrary driver-supplied blob.
pub fn parse_link(data: &[u8]) -> Result<String> {
    let invalid = || FspError::NTSTATUS(STATUS_IO_REPARSE_DATA_INVALID);
    if data.len() < 20 || data.len() > 16384 {
        return Err(invalid());
    }
    let word = |i| u16::from_le_bytes([data[i], data[i + 1]]) as usize;
    if data[..4] != IO_REPARSE_TAG_SYMLINK.to_le_bytes() || data[16..20] != 1u32.to_le_bytes() {
        return Err(FspError::NTSTATUS(STATUS_NOT_SUPPORTED));
    }
    if word(4) + 8 != data.len() {
        return Err(invalid());
    }
    let read_name = |i| {
        let start = 20 + word(i);
        let end = start + word(i + 2);
        if start % 2 != 0 || end % 2 != 0 || end > data.len() {
            return Err(invalid());
        }
        let units = data[start..end]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect::<Vec<_>>();
        String::from_utf16(&units).map_err(|_| invalid())
    };
    let target = read_name(8)?;
    let display = read_name(12)?;
    if !display.is_empty() && display != target {
        return Err(invalid());
    }
    Ok(target)
}

pub fn get_link(db: &zd_core::Index, id: zd_core::NodeId, buffer: &mut [u8]) -> Result<u64> {
    let target = db
        .windows(id)
        .and_then(|m| m.symlink.as_deref())
        .ok_or(FspError::NTSTATUS(STATUS_NOT_A_REPARSE_POINT))?;
    write_link(target, buffer)
}

fn write_link(target: &str, buffer: &mut [u8]) -> Result<u64> {
    let bytes = zd_core::names::display(target);
    let n = bytes.len();
    let size = 20 + 2 * n;
    if buffer.len() < size {
        return Err(FspError::NTSTATUS(STATUS_BUFFER_TOO_SMALL));
    }
    buffer[..4].copy_from_slice(&IO_REPARSE_TAG_SYMLINK.to_le_bytes());
    for (pair, value) in
        buffer[4..16]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip([size - 8, 0, 0, n, n, n])
    {
        pair.copy_from_slice(&(value as u16).to_le_bytes());
    }
    buffer[16..20].copy_from_slice(&1u32.to_le_bytes());
    buffer[20..20 + n].copy_from_slice(&bytes);
    buffer[20 + n..size].copy_from_slice(&bytes);
    Ok(size as u64)
}

#[test]
fn link_buffer_bounds() {
    let mut buffer = [0; 256];
    let target = r"sub\日本語.txt";
    let len = write_link(target, &mut buffer).unwrap() as usize;
    assert_eq!(parse_link(&buffer[..len]).unwrap(), target);
    for end in 0..len {
        assert!(parse_link(&buffer[..end]).is_err());
    }
    buffer[16] = 0;
    assert!(parse_link(&buffer[..len]).is_err());
    buffer[16] = 1;
    buffer[8] = 255;
    assert!(parse_link(&buffer[..len]).is_err());
}
