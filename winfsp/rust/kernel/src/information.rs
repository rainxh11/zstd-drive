//! File name, seek and compound query layouts in fileinfo.c.
use winfsp_driver::{
    ops::{self, FileInfo, FileState},
    status::*,
};

/// WSL metadata returned in the four well-known extended attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LxStat {
    pub flags: u32,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    pub device_major: u32,
    pub device_minor: u32,
}
pub fn lx_from_eas(bytes: &[u8]) -> Result<LxStat, Status> {
    let mut result = LxStat::default();
    let mut entries = ops::EaEntries::from_provider(bytes);
    while let Some(ea) = entries.next_entry()? {
        let value = ea.value;
        if ea.name.eq_ignore_ascii_case(b"$LXUID") && value.len() == 4 {
            result.flags |= 1;
            result.uid = u32::from_le_bytes(value.try_into().unwrap());
        } else if ea.name.eq_ignore_ascii_case(b"$LXGID") && value.len() == 4 {
            result.flags |= 2;
            result.gid = u32::from_le_bytes(value.try_into().unwrap());
        } else if ea.name.eq_ignore_ascii_case(b"$LXMOD") && value.len() == 4 {
            result.flags |= 4;
            result.mode = u32::from_le_bytes(value.try_into().unwrap());
        } else if ea.name.eq_ignore_ascii_case(b"$LXDEV") && value.len() == 8 {
            let device = u64::from_le_bytes(value.try_into().unwrap());
            result.flags |= 8;
            result.device_major = (device >> 32) as u32;
            result.device_minor = device as u32;
        }
    }
    Ok(result)
}
pub fn finish_stat(class: u32, out: &mut [u8], effective: u32, lx: LxStat) -> Result<(), Status> {
    let size = match class {
        68 => 72,
        70 => 96,
        _ => return Err(INVALID_PARAMETER),
    };
    if out.len() < size {
        return Err(BUFFER_TOO_SMALL);
    }
    out[68..72].copy_from_slice(&effective.to_le_bytes());
    if class == 70 {
        for (i, value) in [
            lx.flags,
            lx.uid,
            lx.gid,
            lx.mode,
            lx.device_major,
            lx.device_minor,
        ]
        .into_iter()
        .enumerate()
        {
            out[72 + i * 4..76 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    Ok(())
}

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
            if flags & 8 != 0 {
                return Err(Status(0xc00000bb)); // STATUS_NOT_SUPPORTED: ON_CLOSE
            }
            Ok(flags)
        }
        _ => Err(INVALID_PARAMETER),
    }
}

/// WinFsp strips FORCE_IMAGE_SECTION_CHECK after performing it locally, and
/// sends no POSIX/readonly bits when the caller clears delete disposition.
pub fn effective_disposition(flags: u32) -> u32 {
    if flags & 1 == 0 {
        0
    } else {
        flags & (1 | 2 | 16)
    }
}

/// Validate the volume and node constraints before starting a disposition.
pub fn validate_disposition(
    class: u32,
    bytes: &[u8],
    supports_posix: bool,
    root: bool,
    posix_deleted: bool,
) -> Result<u32, Status> {
    if class == 64 && !supports_posix {
        return Err(INVALID_PARAMETER);
    }
    let flags = disposition(class, bytes)?;
    if root {
        return Err(Status(0xc0000121));
    }
    if posix_deleted {
        return Err(Status(0xc0000123));
    }
    Ok(flags)
}

/// Decide the optional WinFsp regular-file disposition shortcut. None means
/// cached attributes are unavailable and the filesystem must decide.
pub fn disposition_shortcut(flags: u32, attributes: Option<u32>) -> Option<Result<(), Status>> {
    if flags & (1 | 16) == 1 {
        let attributes = attributes?;
        if attributes & 1 != 0 {
            return Some(Err(Status(0xc0000121)));
        }
    }
    Some(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stat_lx_eas_are_case_insensitive_and_require_exact_lengths() {
        let mut bytes = [0u8; 64];
        bytes[0..4].copy_from_slice(&20u32.to_le_bytes());
        bytes[5] = 6;
        bytes[6..8].copy_from_slice(&4u16.to_le_bytes());
        bytes[8..14].copy_from_slice(b"$lxuid");
        bytes[15..19].copy_from_slice(&42u32.to_le_bytes());
        bytes[20..24].copy_from_slice(&20u32.to_le_bytes());
        bytes[25] = 6;
        bytes[26..28].copy_from_slice(&3u16.to_le_bytes());
        bytes[28..34].copy_from_slice(b"$LXGID");
        bytes[40..44].copy_from_slice(&0u32.to_le_bytes());
        bytes[45] = 6;
        bytes[46..48].copy_from_slice(&8u16.to_le_bytes());
        bytes[48..54].copy_from_slice(b"$LXDEV");
        bytes[55..63].copy_from_slice(&((12u64 << 32) | 34).to_le_bytes());
        let lx = lx_from_eas(&bytes[..63]).unwrap();
        assert_eq!(lx.flags, 9);
        assert_eq!(
            (lx.uid, lx.gid, lx.device_major, lx.device_minor),
            (42, 0, 12, 34)
        );
        let mut output = [0u8; 96];
        finish_stat(70, &mut output, 0x1234, lx).unwrap();
        assert_eq!(
            u32::from_le_bytes(output[68..72].try_into().unwrap()),
            0x1234
        );
        assert_eq!(u32::from_le_bytes(output[72..76].try_into().unwrap()), 9);
        assert_eq!(u32::from_le_bytes(output[88..92].try_into().unwrap()), 12);
        assert_eq!(u32::from_le_bytes(output[92..96].try_into().unwrap()), 34);
        assert_eq!(
            finish_stat(70, &mut output[..95], 0, lx),
            Err(BUFFER_TOO_SMALL)
        );
        assert_eq!(lx_from_eas(&bytes[..60]), Err(INTERNAL_ERROR));
    }
    #[test]
    fn stat_layouts_report_exact_lengths_and_base_metadata() {
        let info = FileInfo {
            allocation_size: 512,
            file_size: 123,
            creation_time: 1,
            last_access_time: 2,
            last_write_time: 3,
            change_time: 4,
            attributes: 0,
            reparse_tag: 7,
            index_number: 10,
            hard_links: 9,
            ea_size: 0,
        };
        let state = FileState {
            index_number: 88,
            delete_pending: false,
            directory: false,
            position: 0,
            extended_attributes: true,
        };
        let mut out = [0u8; 96];
        assert_eq!(
            ops::copy_file_information(68, &info, state, &mut out[..71]),
            Err(BUFFER_TOO_SMALL)
        );
        assert_eq!(
            ops::copy_file_information(68, &info, state, &mut out),
            Ok(72)
        );
        assert_eq!(u64::from_le_bytes(out[..8].try_into().unwrap()), 88);
        assert_eq!(u64::from_le_bytes(out[48..56].try_into().unwrap()), 123);
        assert_eq!(u32::from_le_bytes(out[56..60].try_into().unwrap()), 0x80);
        assert_eq!(u32::from_le_bytes(out[60..64].try_into().unwrap()), 7);
        assert_eq!(u32::from_le_bytes(out[64..68].try_into().unwrap()), 1);
        assert_eq!(
            ops::copy_file_information(70, &info, state, &mut out[..95]),
            Err(BUFFER_TOO_SMALL)
        );
        assert_eq!(
            ops::copy_file_information(70, &info, state, &mut out),
            Ok(96)
        );
        assert!(out[68..].iter().all(|b| *b == 0));
    }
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
        assert_eq!(disposition(64, &[23, 0, 0, 0]), Ok(23));
        assert_eq!(disposition(64, &[8, 0, 0, 0]), Err(Status(0xc00000bb)));
        assert_eq!(disposition(64, &[32, 0, 0, 0]), Err(INVALID_PARAMETER));
        assert_eq!(effective_disposition(23), 19);
        assert_eq!(effective_disposition(18), 0);
        assert_eq!(
            validate_disposition(64, &[1, 0, 0, 0], false, false, false),
            Err(INVALID_PARAMETER)
        );
        assert_eq!(
            validate_disposition(13, &[1], false, true, false),
            Err(Status(0xc0000121))
        );
        assert_eq!(
            validate_disposition(13, &[1], false, false, true),
            Err(Status(0xc0000123))
        );
        assert_eq!(disposition_shortcut(1, None), None);
        assert_eq!(
            disposition_shortcut(1, Some(1)),
            Some(Err(Status(0xc0000121)))
        );
        assert_eq!(disposition_shortcut(17, None), Some(Ok(())));
        assert_eq!(disposition_shortcut(0, None), Some(Ok(())));
    }
}
