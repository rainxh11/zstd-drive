//! File name, seek and compound query layouts in fileinfo.c.
use winfsp_driver::{
    ops::{self, FileInfo, FileState},
    status::*,
};

/// Convert Windows "leave unchanged" sentinels to the WinFsp wire format.
/// Cleanup flags and notifications must reflect the same normalized fields.
pub(crate) fn normalize_set(
    mut operation: ops::SetInformation<'_>,
    directory: bool,
) -> Result<ops::SetInformation<'_>, Status> {
    use crate::wdk::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_TEMPORARY};
    if let ops::SetInformation::Basic {
        attributes,
        creation,
        access,
        write,
        change,
    } = &mut operation
    {
        if directory && *attributes & FILE_ATTRIBUTE_TEMPORARY != 0 {
            return Err(INVALID_PARAMETER);
        }
        if *attributes == 0 {
            *attributes = u32::MAX;
        } else {
            *attributes &= !(FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_NORMAL);
            if directory {
                *attributes |= FILE_ATTRIBUTE_DIRECTORY;
            }
        }
        for field in [creation, access, write, change] {
            if *field == u64::MAX {
                *field = 0;
            }
        }
    }
    Ok(operation)
}

#[test]
fn basic_information_respects_windows_sentinels() {
    let basic = |attributes| ops::SetInformation::Basic {
        attributes,
        creation: u64::MAX,
        access: 1,
        write: 0,
        change: u64::MAX,
    };
    for (attr, dir, expected) in [
        (0, false, u32::MAX),
        (0x80, false, 0),
        (0x12, false, 2),
        (2, true, 0x12),
    ] {
        let converted = normalize_set(basic(attr), dir).unwrap();
        assert!(matches!(converted,ops::SetInformation::Basic{
            attributes,creation:0,access:1,write:0,change:0
        } if attributes==expected));
    }
    assert!(matches!(
        normalize_set(basic(0x100), true),
        Err(INVALID_PARAMETER)
    ));
}

pub fn file_name(prefix: &[u8], name: &[u8], dst: &mut [u8]) -> Result<(Status, usize), Status> {
    if [prefix, name]
        .iter()
        .any(|s| !s.len().is_multiple_of(2) || s.len() > u16::MAX as usize)
    {
        return Err(INVALID_PARAMETER);
    }
    if dst.len() < 4 {
        return Err(BUFFER_TOO_SMALL);
    }
    let length = prefix.len() + name.len();
    dst[..4].copy_from_slice(&(length as u32).to_le_bytes());
    let mut n = 0;
    for part in [prefix, name] {
        let copy = part.len().min(dst.len() - 4 - n);
        dst[4 + n..4 + n + copy].copy_from_slice(&part[..copy]);
        n += copy;
    }
    Ok((
        if n == length {
            SUCCESS
        } else {
            BUFFER_OVERFLOW
        },
        4 + n,
    ))
}

pub fn all(
    info: &FileInfo,
    state: FileState,
    prefix: &[u8],
    name: &[u8],
    dst: &mut [u8],
) -> Result<(Status, usize), Status> {
    // FILE_ALL_INFORMATION combines these structures at fixed x64 WDK
    // offsets. Preserve the access, mode and alignment fields filled by I/O.
    if dst.len() < 100 {
        return Err(BUFFER_TOO_SMALL);
    }
    for (class, start, end) in [
        (4, 0, 40),
        (5, 40, 64),
        (6, 64, 72),
        (7, 72, 76),
        (14, 80, 88),
    ] {
        ops::copy_file_information(class, info, state, &mut dst[start..end])?;
    }
    let (status, n) = file_name(prefix, name, &mut dst[96..])?;
    Ok((status, n + 96))
}

pub fn position(bytes: &[u8], alignment: Option<u32>) -> Result<i64, Status> {
    let pos = i64::from_le_bytes(*bytes.first_chunk().ok_or(INVALID_PARAMETER)?);
    if pos < 0 || alignment.is_some_and(|a| a == 0 || !(pos as u64).is_multiple_of(a as u64)) {
        return Err(INVALID_PARAMETER);
    }
    Ok(pos)
}

pub fn disposition(class: u32, bytes: &[u8]) -> Result<u32, Status> {
    match class {
        13 => Ok((*bytes.first().ok_or(INVALID_PARAMETER)? != 0) as u32),
        64 => {
            let flags = u32::from_le_bytes(*bytes.first_chunk().ok_or(INVALID_PARAMETER)?);
            if flags & !31 != 0 {
                return Err(INVALID_PARAMETER);
            }
            Ok(flags)
        }
        _ => Err(INVALID_PARAMETER),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unc_prefix_counts_toward_required_size_even_when_truncated() {
        let prefix = b"\\\0a\0\\\0b\0";
        let name = b"\\\0";
        for capacity in 4..=14 {
            let mut dst = [0xFF; 14];
            let status = if capacity == 14 {
                SUCCESS
            } else {
                BUFFER_OVERFLOW
            };
            assert_eq!(
                file_name(prefix, name, &mut dst[..capacity]),
                Ok((status, capacity))
            );
            assert_eq!(&dst[..4], &10u32.to_le_bytes());
            assert_eq!(&dst[4..capacity], &b"\\\0a\0\\\0b\0\\\0"[..capacity - 4]);
            assert!(dst[capacity..].iter().all(|&b| b == 0xFF));
        }
    }
    #[test]
    fn compound_offsets_short_name_and_seeks() {
        let info = FileInfo {
            attributes: 32,
            reparse_tag: 0,
            allocation_size: 4096,
            file_size: 19,
            creation_time: 1,
            last_access_time: 2,
            last_write_time: 3,
            change_time: 4,
            index_number: 5,
            hard_links: 1,
            ea_size: 0,
        };
        let state = FileState {
            index_number: 5,
            delete_pending: false,
            directory: false,
            position: 16,
            extended_attributes: false,
        };
        let mut dst = [0u8; 112];
        dst[76] = 0x88;
        let name = b"\\\0a\0b\0c\0";
        assert_eq!(
            all(&info, state, &[], name, &mut dst[..104]),
            Ok((BUFFER_OVERFLOW, 104))
        );
        assert_eq!(dst[76], 0x88);
        assert_eq!((dst[48], dst[64], dst[80], dst[96]), (19, 5, 16, 8));
        assert_eq!(all(&info, state, &[], name, &mut dst), Ok((SUCCESS, 108)));
        assert_eq!(&dst[100..108], name);
        assert_eq!(position(&512i64.to_le_bytes(), Some(512)), Ok(512));
        assert_eq!(
            position(&513i64.to_le_bytes(), Some(512)),
            Err(INVALID_PARAMETER)
        );
        assert_eq!(
            position(&(-1i64).to_le_bytes(), None),
            Err(INVALID_PARAMETER)
        );
        assert_eq!(disposition(64, &[31, 0, 0, 0]), Ok(31));
        assert_eq!(disposition(64, &[32, 0, 0, 0]), Err(INVALID_PARAMETER));
    }
}
