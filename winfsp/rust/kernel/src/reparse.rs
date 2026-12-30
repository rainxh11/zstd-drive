//! STATUS_REPARSE replies from an untrusted user filesystem.
use winfsp_driver::status::*;
pub const REPARSE: Status = Status(0x104);
#[cfg(not(test))]
const INVALID: Status = Status(0xc0000278);
const UNRESOLVED: Status = Status(0xc0000280);
const SYMLINK: u32 = 0xa000000c;

fn target(tag: u32, payload: &[u8]) -> Result<(bool, &[u8]), Status> {
    let (relative, path) = match tag {
        0 => (false, payload),
        SYMLINK if payload.len() >= 20 => {
            let start = u16::from_le_bytes([payload[8], payload[9]]) as usize;
            let len = u16::from_le_bytes([payload[10], payload[11]]) as usize;
            let flags = u32::from_le_bytes([payload[16], payload[17], payload[18], payload[19]]);
            if start & 1 != 0 || flags & !1 != 0 {
                return Err(UNRESOLVED);
            }
            (
                flags == 1,
                payload[20..].get(start..start + len).ok_or(UNRESOLVED)?,
            )
        }
        _ => return Err(UNRESOLVED),
    };
    if !path.starts_with(&[92, 0])
        || path.len() & 1 != 0
        || path.as_chunks::<2>().0.contains(&[0, 0])
    {
        return Err(UNRESOLVED);
    }
    Ok((relative, path))
}
fn prefix(bytes: &[u8]) -> &[u8] {
    let n = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .position(|x| *x == [0, 0])
        .unwrap_or(bytes.len() / 2);
    &bytes[..2 * n]
}

#[cfg(not(test))]
pub(crate) unsafe fn complete(
    v: *mut crate::volume::Volume,
    irp: crate::wdk::PIRP,
    r: &winfsp_driver::ops::Response<'_>,
) -> Result<usize, Status> {
    use crate::{dispatch, wdk::*};
    use core::ptr;
    if r.information == 1 {
        return Ok(1);
    }
    let data = r.payload(24).map_err(|_| INVALID)?;
    const TAG: u32 = u32::from_le_bytes(*b"FspL");
    // SAFETY: volume and file are retained by our dequeued create. The OS
    // validator receives an aligned private copy, never a user pointer.
    unsafe {
        if r.information != 0 {
            if data.len() < 8 || data[..4] != r.information.to_le_bytes() {
                return Err(INVALID);
            }
            let copy: *mut u8 = ExAllocatePool2(0x40, data.len() as u64, TAG).cast();
            if copy.is_null() {
                return Err(INSUFFICIENT_RESOURCES);
            }
            ptr::copy_nonoverlapping(data.as_ptr(), copy, data.len());
            let status = FsRtlValidateReparsePointBuffer(data.len() as u32, copy.cast());
            if status < 0 {
                ExFreePoolWithTag(copy.cast(), TAG);
                return Err(Status(status as u32));
            }
            if r.information != SYMLINK {
                if !(*irp).Tail.Overlay.AuxiliaryBuffer.is_null() {
                    ExFreePoolWithTag(copy.cast(), TAG);
                    return Err(INVALID);
                }
                (*irp).Tail.Overlay.AuxiliaryBuffer = copy.cast();
                return Ok(r.information as usize);
            }
            ExFreePoolWithTag(copy.cast(), TAG);
        }
        let (relative, path) = target(r.information, data)?;
        let device = if relative {
            (*v).name
                .as_slice()
                .get(..(*v).name_len)
                .ok_or(INTERNAL_ERROR)?
        } else {
            &[]
        };
        let unc = if relative && (*v).network {
            prefix(&(*v).params.bytes()[40..424])
        } else {
            &[]
        };
        let bytes = core::mem::size_of_val(device);
        let len = u16::try_from(bytes + unc.len() + path.len()).map_err(|_| UNRESOLVED)?;
        let buffer = ExAllocatePool2(0x40, len as u64, TAG).cast::<u8>();
        if buffer.is_null() {
            return Err(INSUFFICIENT_RESOURCES);
        }
        ptr::copy_nonoverlapping(device.as_ptr().cast(), buffer, bytes);
        ptr::copy_nonoverlapping(unc.as_ptr(), buffer.add(bytes), unc.len());
        ptr::copy_nonoverlapping(path.as_ptr(), buffer.add(bytes + unc.len()), path.len());
        let status =
            IoReplaceFileObjectName((*dispatch::stack(irp)).FileObject, buffer.cast(), len);
        ExFreePoolWithTag(buffer.cast(), TAG);
        if status < 0 {
            return Err(Status(status as u32));
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checked_link_and_absolute_path() {
        let mut b = [0u8; 26];
        b[8] = 2;
        b[10] = 4;
        b[16] = 1;
        b[22..].copy_from_slice(&[92, 0, 65, 0]);
        assert_eq!(target(SYMLINK, &b), Ok((true, &b[22..])));
        assert_eq!(target(0, &b[22..]), Ok((false, &b[22..])));
        assert_eq!(prefix(&[92, 0, 65, 0, 0, 0, 42, 0]), &[92, 0, 65, 0]);
        for i in 0..26 {
            assert!(target(SYMLINK, &b[..i]).is_err());
        }
        b[8] = 1;
        assert!(target(SYMLINK, &b).is_err());
        b[8] = 2;
        b[10] = 3;
        assert!(target(SYMLINK, &b).is_err());
        assert!(target(0, &[92, 0, 0, 0]).is_err());
        assert!(target(0, &[65, 0]).is_err());
    }
}
