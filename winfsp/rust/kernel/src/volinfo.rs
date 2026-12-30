//! IRP_MJ_QUERY_VOLUME_INFORMATION and IRP_MJ_SET_VOLUME_INFORMATION.
use crate::{dispatch, transport, volume::Volume, wdk::*};
use core::{num::NonZeroU64, ptr, slice};
use winfsp_driver::{
    ops::{self, VolumeGeometry},
    status::*,
    volume::Params,
    wire::Reply,
};

pub fn geometry(params: &Params) -> VolumeGeometry {
    let b = params.bytes();
    VolumeGeometry {
        sector_size: u16::from_le_bytes([b[2], b[3]]) as u32,
        sectors_per_allocation_unit: u16::from_le_bytes([b[4], b[5]]) as u32,
        creation_time: u64::from_le_bytes(*b[8..].first_chunk().unwrap()),
        serial_number: u32::from_le_bytes(*b[16..].first_chunk().unwrap()),
    }
}
pub fn flags(params: &Params) -> u32 {
    u32::from_le_bytes(*params.bytes()[36..].first_chunk().unwrap())
}
fn expiration(timeout_ms: u32, now: u64) -> u64 {
    match timeout_ms {
        0 => 0,
        u32::MAX => u64::MAX,
        _ => now.saturating_add(u64::from(timeout_ms) * 10_000),
    }
}
pub fn file_expiration(params: &Params) -> u64 {
    let bytes = params.bytes();
    let timeout = u32::from_le_bytes([bytes[32], bytes[33], bytes[34], bytes[35]]);
    let mut stamp = 0;
    // SAFETY: interrupt time can be queried at any IRQL, stamp is writable.
    expiration(timeout, unsafe { KeQueryInterruptTimePrecise(&mut stamp) })
}
pub fn security_expiration(params: &Params) -> u64 {
    let b = params.bytes();
    let mut stamp = 0;
    // SAFETY: valid local storage, legal at any IRQL.
    expiration(
        u32::from_le_bytes([b[468], b[469], b[470], b[471]]),
        unsafe { KeQueryInterruptTimePrecise(&mut stamp) },
    )
}
#[test]
fn file_timeout_in_interrupt_ticks() {
    assert_eq!(expiration(0, 100), 0);
    assert_eq!(expiration(250, 100), 2_500_100);
    assert_eq!(expiration(u32::MAX, 100), u64::MAX);
    assert_eq!(expiration(1, u64::MAX - 1), u64::MAX);
}
fn remote_query_minimum(class: u32) -> Option<usize> {
    match class {
        1 | 3 => Some(24),
        7 => Some(32),
        _ => None,
    }
}
fn local(
    params: &Params,
    characteristics: u32,
    class: u32,
    out: &mut [u8],
) -> Result<(Status, usize), Status> {
    let min = match class {
        4 => 8,
        5 => 16,
        11 => 28,
        _ => return Err(INVALID_PARAMETER),
    };
    if out.len() < min {
        return Err(BUFFER_TOO_SMALL);
    }
    out[..min].fill(0);
    match class {
        4 => {
            out[..4].copy_from_slice(&FILE_DEVICE_DISK.to_le_bytes());
            out[4..8].copy_from_slice(&characteristics.to_le_bytes());
        }
        5 => {
            let f = flags(params);
            let mut attr = f & 15;
            for (bit, mask) in [
                (4, 0x80),
                (6, 0x40000),
                (8, 0x800000),
                (9, 0x80000),
                (29, 0x400),
            ] {
                if f & (1 << bit) != 0 {
                    attr |= mask;
                }
            }
            let b = params.bytes();
            out[..4].copy_from_slice(&attr.to_le_bytes());
            out[4..6].copy_from_slice(&b[6..8]);
            let name = &b[424..456];
            let end = name
                .as_chunks::<2>()
                .0
                .iter()
                .position(|pair| *pair == [0, 0])
                .unwrap_or(16)
                * 2;
            let first = u16::from_le_bytes([name[0], name[1]]);
            let prefix: &[u8] = if matches!(first, 0 | 45 | 47 | 92) {
                b"W\0i\0n\0F\0s\0p\0"
            } else {
                &[]
            };
            let total = prefix.len() + end;
            out[8..12].copy_from_slice(&(total as u32).to_le_bytes());
            let n = total.min(out.len() - 12);
            for (dest, src) in out[12..].iter_mut().zip(prefix.iter().chain(&name[..end])) {
                *dest = *src;
            }
            return Ok((if n < total { BUFFER_OVERFLOW } else { SUCCESS }, 12 + n));
        }
        _ => {
            for field in out[..16].as_chunks_mut::<4>().0 {
                field.copy_from_slice(&geometry(params).sector_size.to_le_bytes());
            }
            out[16] = 7;
        }
    }
    Ok((SUCCESS, min))
}
struct VolumeInfo {
    volume: *mut Volume,
    epoch: u64,
    geometry: VolumeGeometry,
    class: u32,
    len: usize,
    set: bool,
}
const VOLUME_KEY: crate::metacache::Key = crate::metacache::Key {
    file: 0,
    kind: ops::QUERY_VOLUME,
    mask: 0,
};

unsafe fn buffer<'a>(irp: PIRP, len: usize) -> Result<&'a mut [u8], Status> {
    if len == 0 {
        return Ok(&mut []);
    }
    // SAFETY: volume queries use the I/O manager's buffered I/O, with
    // exclusive ownership until the packet is returned to the queue.
    unsafe {
        let p = (*irp).AssociatedIrp.SystemBuffer;
        if p.is_null() {
            return Err(INVALID_PARAMETER);
        }
        Ok(slice::from_raw_parts_mut(p.cast(), len))
    }
}
fn label(data: &[u8]) -> Result<&[u8], Status> {
    if data.len() < 8 {
        return Err(INVALID_PARAMETER);
    }
    let n = u32::from_le_bytes(*data.first_chunk().ok_or(INVALID_PARAMETER)?) as usize;
    if n & 1 != 0 || n > u16::MAX as usize - 2 {
        return Err(INVALID_PARAMETER);
    }
    data.get(4..4 + n).ok_or(INVALID_PARAMETER)
}
fn encode_label(
    builder: &mut ops::RequestBuilder<'_>,
    label: &[u8],
    scratch: &mut [u8],
) -> Result<(), Status> {
    let size = label.len().checked_add(2).ok_or(INVALID_PARAMETER)?;
    let text = scratch.get_mut(..size).ok_or(BUFFER_TOO_SMALL)?;
    text[..label.len()].copy_from_slice(label);
    text[label.len()..].fill(0);
    builder.set_volume_label(text)?;
    Ok(())
}
// SAFETY: the transport pins the volume and the packet's system buffer. The CSQ
// ensures encode and finish have exclusive ownership at PASSIVE_LEVEL.
unsafe impl transport::Operation for VolumeInfo {
    unsafe fn encode(
        &mut self,
        irp: PIRP,
        hint: NonZeroU64,
        out: &mut [u8],
    ) -> Result<usize, Status> {
        let kind = if self.set {
            ops::SET_VOLUME
        } else {
            ops::QUERY_VOLUME
        };
        let mut b = ops::RequestBuilder::new(out, kind, hint)?;
        if self.set {
            // SAFETY: validated buffered set request.
            let data = unsafe { buffer(irp, self.len) }?;
            let label = label(data)?;
            let len = label.len() + 2;
            // Allocate temporary terminated UTF-16 text as required by the
            // user-mode transaction protocol, then release it after copying.
            const TAG: u32 = u32::from_le_bytes(*b"lpsF");
            // SAFETY: the nonpaged allocation is owned until the copy finishes.
            let text = unsafe { ExAllocatePool2(0x40, len as u64, TAG) }.cast::<u8>();
            if text.is_null() {
                return Err(INSUFFICIENT_RESOURCES);
            }
            // SAFETY: scratch is the uniquely owned allocation above.
            let scratch = unsafe { slice::from_raw_parts_mut(text, len) };
            let result = encode_label(&mut b, label, scratch);
            // SAFETY: allocation has exactly one owner and is no longer borrowed.
            unsafe { ExFreePoolWithTag(text.cast(), TAG) };
            result?;
        }
        Ok(b.finish().len())
    }
    unsafe fn finish(&mut self, irp: PIRP, result: Result<&Reply<'_>, Status>) -> (Status, usize) {
        let r = result.and_then(|reply| {
            let response = reply.response(if self.set {
                ops::SET_VOLUME
            } else {
                ops::QUERY_VOLUME
            })?;
            if !response.status.success() {
                return Err(response.status);
            }
            if self.set {
                response.volume_info()?;
                // SAFETY: volume rundown remains held through this callback.
                unsafe {
                    (*self.volume).metadata.invalidate();
                }
                return Ok((SUCCESS, 0));
            }
            let info = response.volume_info()?;
            // SAFETY: the dequeued query owns the entire output region.
            let out = unsafe { buffer(irp, self.len) }?;
            let copied = ops::copy_volume_information(self.class, &info, self.geometry, out)?;
            // SAFETY: the transport owns a volume reference throughout.
            unsafe {
                (*self.volume).metadata.remember(
                    VOLUME_KEY,
                    self.epoch,
                    &(*self.volume).params,
                    reply,
                );
            }
            Ok((copied.status, copied.written))
        });
        r.unwrap_or_else(|s| (s, 0))
    }
}
/// # Safety
/// Called for a validated live volume at PASSIVE_LEVEL, with a fresh
/// query/set-volume packet and an initialized dispatch context.
pub unsafe fn handle(
    v: *mut Volume,
    device: PDEVICE_OBJECT,
    irp: PIRP,
) -> Result<(Status, usize), Status> {
    // SAFETY: the active stack union is selected by the dispatcher.
    unsafe {
        if !crate::volume::ready(v) {
            return Err(CANCELLED);
        }
        let sp = dispatch::stack(irp);
        let (set, class, len) = match (*sp).MajorFunction {
            10 => {
                let p = (*sp).Parameters.QueryVolume;
                (false, p.FsInformationClass as u32, p.Length as usize)
            }
            11 => {
                let p = (*sp).Parameters.SetVolume;
                (true, p.FsInformationClass as u32, p.Length as usize)
            }
            _ => return Err(INVALID_DEVICE_REQUEST),
        };
        let params = &(*v).params;
        if set {
            if class != 2 {
                return Err(INVALID_PARAMETER);
            }
            if flags(params) & (1 << 9) != 0 {
                return Err(Status(0xc00000a2));
            }
            label(buffer(irp, len)?)?;
        } else {
            if len != 0 {
                let p = (*irp).AssociatedIrp.SystemBuffer;
                if p.is_null() {
                    return Err(INVALID_PARAMETER);
                }
                ptr::write_bytes(p.cast::<u8>(), 0, len);
            }
            if let Some(minimum) = remote_query_minimum(class) {
                if len < minimum {
                    return Err(BUFFER_TOO_SMALL);
                }
            } else {
                return local(params, (*device).Characteristics, class, buffer(irp, len)?);
            }
        }
        if !set
            && let Some(result) = (*v).metadata.lookup(VOLUME_KEY, |record| {
                let info = record.response(ops::QUERY_VOLUME)?.volume_info()?;
                let copied = ops::copy_volume_information(
                    class,
                    &info,
                    geometry(params),
                    buffer(irp, len)?,
                )?;
                Ok((copied.status, copied.written))
            })
        {
            return result;
        }
        let state = VolumeInfo {
            volume: v,
            epoch: (*v).metadata.epoch(),
            geometry: geometry(params),
            class,
            len,
            set,
        };
        transport::post(
            device,
            ptr::addr_of_mut!((*v).queue).cast(),
            irp,
            state,
            0,
            false,
        )
        .map_err(|e| e.0)?;
        Ok((PENDING, 0))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_volume_classes_check_minimum_before_posting() {
        assert_eq!(remote_query_minimum(1), Some(24));
        assert_eq!(remote_query_minimum(3), Some(24));
        assert_eq!(remote_query_minimum(7), Some(32));
        assert_eq!(remote_query_minimum(5), None);
    }
    #[test]
    fn set_label_encodes_terminated_long_name() {
        let label = [b'A', 0].repeat(33);
        let mut scratch = [0u8; 68];
        let mut request = [0u8; ops::REQUEST_HEADER + 68];
        let mut builder =
            ops::RequestBuilder::new(&mut request, ops::SET_VOLUME, NonZeroU64::new(1).unwrap())
                .unwrap();
        encode_label(&mut builder, &label, &mut scratch).unwrap();
        let encoded = builder.finish();
        assert_eq!(&encoded[22..24], &68u16.to_le_bytes());
        assert_eq!(
            &encoded[ops::REQUEST_HEADER..ops::REQUEST_HEADER + 66],
            &label
        );
        assert_eq!(&encoded[ops::REQUEST_HEADER + 66..], &[0, 0]);
    }
    #[test]
    fn filesystem_name_sector_and_label_bounds() {
        let mut p = [0xf000u16; 456];
        p[36] = 0xf04f;
        p[37] = 0xf003;
        p[39] = 0xf020;
        let params = Params::decode(&p, false).unwrap();
        let mut out = [0xcc; 32];
        assert_eq!(
            local(&params, 0, 5, &mut out[..16]),
            Ok((BUFFER_OVERFLOW, 16))
        );
        assert_eq!(local(&params, 0, 5, &mut out), Ok((SUCCESS, 24)));
        assert_eq!(&out[12..24], b"W\0i\0n\0F\0s\0p\0");
        assert_eq!(&out[..4], &0x008c040fu32.to_le_bytes());
        assert_eq!(local(&params, 0, 11, &mut out), Ok((SUCCESS, 28)));
        assert_eq!(&out[..4], &512u32.to_le_bytes());
        assert_eq!(label(&[2, 0, 0, 0, 65, 0, 0, 0]), Ok(&[65, 0][..]));
        assert_eq!(label(&[1, 0, 0, 0, 65, 0, 0, 0]), Err(INVALID_PARAMETER));
        assert_eq!(label(&[64, 0, 0, 0]), Err(INVALID_PARAMETER));
        let mut long = [0u8; 70];
        long[..4].copy_from_slice(&66u32.to_le_bytes());
        assert_eq!(label(&long).unwrap().len(), 66);
    }
}
