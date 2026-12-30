//! Directory state retained by a single open handle.
#[repr(C)]
pub struct Cursor {
    pattern: [u16; 256],
    pattern_len: u16,
    marker: [u16; 256],
    marker_len: u16,
    ended: bool,
    matched: bool,
    pub ea_index: u32,
}
impl Cursor {
    pub const fn new() -> Self {
        Self {
            pattern: [0; 256],
            pattern_len: 0,
            marker: [0; 256],
            marker_len: 0,
            ended: false,
            matched: false,
            ea_index: 1,
        }
    }
}
impl Default for Cursor {
    fn default() -> Self {
        Self::new()
    }
}
use winfsp_driver::{ops, status::*};
const NO_MORE: Status = Status(0x80000006);
const NOT_FOUND: Status = Status(0xc000000f);
struct Format {
    class: u32,
    single: bool,
    ea: bool,
    offset: bool,
}
impl Cursor {
    fn restart(&mut self, pattern: Option<&[u16]>) -> Result<(), Status> {
        if let Some(value) = pattern {
            if value.len() > 255 {
                return Err(INVALID_PARAMETER);
            }
            self.pattern[..value.len()].copy_from_slice(value);
            self.pattern[value.len()] = 0;
            self.pattern_len = value.len() as u16;
        }
        self.marker_len = 0;
        self.ended = false;
        self.matched = false;
        Ok(())
    }
    fn terminal_status(&self) -> Status {
        if self.matched { NO_MORE } else { NOT_FOUND }
    }
    fn remember(&mut self, rec: &[u8], offset: bool) -> Result<bool, Status> {
        let name = if offset { &rec[80..88] } else { &rec[104..] };
        let n = name.len() / 2;
        if n == 0 || n > 255 {
            return Err(INTERNAL_ERROR);
        }
        let mut changed = self.marker_len as usize != n;
        for (i, b) in name.as_chunks::<2>().0.iter().enumerate() {
            let v = u16::from_le_bytes(*b);
            changed |= self.marker[i] != v;
            self.marker[i] = v;
        }
        self.marker[n] = 0;
        self.marker_len = n as u16;
        Ok(changed)
    }
    fn copy(
        &mut self,
        data: &[u8],
        out: &mut [u8],
        format: Format,
        mut matches: impl FnMut(&[u16], &[u8]) -> Result<bool, Status>,
    ) -> Result<(Status, usize), Status> {
        let mut pos = 0usize;
        let mut previous = 0usize;
        let mut input = data;
        let mut advanced = false;
        while !input.is_empty() {
            let Some(rec) = ops::Records::directories(input).next_record()? else {
                self.ended = true;
                break;
            };
            let next = rec.len().next_multiple_of(8).min(input.len());
            input = &input[next..];
            if rec.len() == 104 || rec.len() > 104 + 510 {
                return Err(INTERNAL_ERROR);
            }
            if !matches(&self.pattern[..self.pattern_len as usize], &rec[104..])? {
                advanced |= self.remember(rec, format.offset)?;
                continue;
            }
            let start = pos.next_multiple_of(8);
            if start >= out.len() && pos != 0 {
                break;
            }
            let result = ops::copy_directory(rec, &mut out[start..], format.class, true, format.ea);
            if pos != 0
                && (result == Err(BUFFER_TOO_SMALL)
                    || matches!(&result,Ok(r) if r.status==BUFFER_OVERFLOW))
            {
                break;
            }
            let copied = result?;
            if pos != 0 {
                out[pos..start].fill(0);
                out[previous..previous + 4]
                    .copy_from_slice(&((start - previous) as u32).to_le_bytes());
            }
            pos = start + copied.written;
            previous = start;
            if copied.status != SUCCESS {
                return Ok((copied.status, pos));
            }
            advanced |= self.remember(rec, format.offset)?;
            if format.single {
                break;
            }
        }
        if pos != 0 {
            self.matched = true;
            return Ok((SUCCESS, pos));
        }
        if self.ended || data.is_empty() {
            self.ended = true;
            return Err(self.terminal_status());
        }
        if !advanced {
            return Err(INTERNAL_ERROR);
        }
        Ok((POST, 0))
    }
}
#[cfg(not(test))]
pub use native::handle;
#[cfg(not(test))]
mod native {
    use super::*;
    use crate::{
        dispatch,
        file::{self, OwnedFileDescriptor},
        memory,
        resources::{self, FULL, NativeFileNode},
        transport, volinfo,
        volume::Volume,
        wdk::*,
    };
    use core::{num::NonZeroU64, ptr, slice};
    use winfsp_driver::{buffer::Access, wire::Reply};
    const TAG: u32 = u32::from_le_bytes(*b"FspD");
    const LIMIT: usize = 65536;
    struct Directory {
        desc: *mut OwnedFileDescriptor,
        node: *mut NativeFileNode,
        buffer: *mut u8,
        mapping: Option<memory::Mapping>,
        length: u32,
        flags: u32,
        retry: bool,
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            drop(self.mapping.take());
            // SAFETY: this owner holds the single pool allocation.
            unsafe {
                ExFreePoolWithTag(self.buffer.cast(), TAG);
            }
        }
    }
    impl Directory {
        unsafe fn done(&mut self, irp: PIRP, r: &Reply<'_>) -> Result<(Status, usize), Status> {
            let reply = r.response(ops::QUERY_DIRECTORY)?;
            if !reply.status.success() {
                return Err(reply.status);
            }
            let n = reply.check_transfer(LIMIT)?;
            // SAFETY: the user process sees only its scratch mapping.
            // Conversion takes place in two private, non-overlapping regions.
            unsafe {
                self.mapping
                    .as_ref()
                    .ok_or(INTERNAL_ERROR)?
                    .copy_back(n as u32)?;
                let data = slice::from_raw_parts(self.buffer, n);
                let sp = dispatch::stack(irp);
                let out = slice::from_raw_parts_mut(
                    self.buffer.add(LIMIT),
                    (self.length as usize).min(LIMIT),
                );
                let format = Format {
                    class: (*sp).Parameters.QueryDirectory.FileInformationClass as u32,
                    single: (*sp).Flags & SL_RETURN_SINGLE_ENTRY as u8 != 0,
                    ea: self.flags & 256 != 0,
                    offset: self.flags & (1 << 27) != 0,
                };
                let cursor = &mut (*self.desc).directory;
                let result = cursor.copy(data, out, format, |pattern, name| {
                    if pattern.is_empty() || pattern == [42] {
                        return Ok(true);
                    }
                    let mut expression = UNICODE_STRING {
                        Length: core::mem::size_of_val(pattern) as u16,
                        MaximumLength: core::mem::size_of_val(pattern) as u16,
                        Buffer: pattern.as_ptr().cast_mut(),
                    };
                    let mut path = UNICODE_STRING {
                        Length: name.len() as u16,
                        MaximumLength: name.len() as u16,
                        Buffer: name.as_ptr().cast_mut().cast(),
                    };
                    Ok(crate::seh::guarded::FsRtlIsNameInExpression(
                        &mut expression,
                        &mut path,
                        (self.flags & 1 == 0) as u8,
                        ptr::null_mut(),
                    )? != 0)
                })?;
                if result.1 != 0 {
                    let dest = memory::system((*irp).MdlAddress, self.length)?;
                    crate::seh::copy(dest, out.as_ptr().cast(), result.1)?;
                }
                Ok(result)
            }
        }
    }
    // SAFETY: the full grant serializes cursor use across iterations.
    // Only the post-cancellation worker or the dispatcher disposes of mappings.
    unsafe impl transport::Operation for Directory {
        unsafe fn encode(
            &mut self,
            irp: PIRP,
            hint: NonZeroU64,
            out: &mut [u8],
        ) -> Result<usize, Status> {
            // SAFETY: descriptor pinned and exclusively held. The marker
            // includes the terminator written by remember.
            unsafe {
                self.retry = false;
                let d = &*self.desc;
                let cursor = &d.directory;
                let marker = (cursor.marker_len != 0).then(|| {
                    slice::from_raw_parts(
                        cursor.marker.as_ptr().cast(),
                        2 * (cursor.marker_len as usize + 1),
                    )
                });
                let mapping = memory::Mapping::scratch(self.buffer.cast(), LIMIT as u32)?;
                let address = mapping.address()?;
                self.mapping = Some(mapping);
                let contexts = (d.native.user_context, d.native.user_context2);
                Ok(file::prepare_directory(
                    irp,
                    dispatch::stack(irp),
                    out,
                    hint,
                    contexts,
                    address,
                    LIMIT as u32,
                    None,
                    marker,
                    self.flags & 1,
                )?
                .len())
            }
        }
        unsafe fn finish(
            &mut self,
            irp: PIRP,
            result: Result<&Reply<'_>, Status>,
        ) -> (Status, usize) {
            // SAFETY: the grant stays with the packet only on a filtered page retry.
            unsafe {
                let result = result.and_then(|r| self.done(irp, r));
                drop(self.mapping.take());
                self.retry = matches!(result, Ok((POST, 0)));
                if !self.retry {
                    resources::release_owner(self.node, FULL, irp.cast());
                }
                result.unwrap_or_else(|s| (s, 0))
            }
        }
        fn again(&self) -> bool {
            self.retry
        }
    }
    /// # Safety
    /// A fresh, validated query-directory packet in the requestor process at
    /// PASSIVE_LEVEL. The file belongs to this volume and pins the descriptor.
    pub unsafe fn handle(
        v: *mut Volume,
        device: PDEVICE_OBJECT,
        irp: PIRP,
    ) -> Result<(Status, usize), Status> {
        // SAFETY: the dispatch path validated the current stack and file.
        unsafe {
            let sp = dispatch::stack(irp);
            let file = (*sp).FileObject;
            let desc = (*file).FsContext2.cast::<OwnedFileDescriptor>();
            let node = (*file).FsContext.cast::<NativeFileNode>();
            if (*sp).MinorFunction != 1 || !(*node).is_directory {
                return Err(INVALID_DEVICE_REQUEST);
            }
            let query = (*sp).Parameters.QueryDirectory;
            if query.Length == 0 {
                return Err(BUFFER_TOO_SMALL);
            }
            memory::lock(irp, query.Length, Access::Write)?;
            if !resources::acquire(node, FULL, true, true) {
                return Err(INSUFFICIENT_RESOURCES);
            }
            let result = (|| {
                let c = &mut (*desc).directory;
                if (*sp).Flags & SL_RESTART_SCAN as u8 != 0 || (c.marker_len == 0 && !c.ended) {
                    let pattern = if query.FileName.is_null() {
                        None
                    } else {
                        let p = &*query.FileName;
                        if p.Length & 1 != 0 || p.Length > p.MaximumLength || p.Buffer.is_null() {
                            return Err(INVALID_PARAMETER);
                        }
                        Some(slice::from_raw_parts(p.Buffer, p.Length as usize / 2))
                    };
                    c.restart(pattern)?;
                }
                if c.ended {
                    return Err(c.terminal_status());
                }
                let buffer: *mut u8 = ExAllocatePool2(0x40, (2 * LIMIT) as u64, TAG).cast();
                if buffer.is_null() {
                    return Err(INSUFFICIENT_RESOURCES);
                }
                Ok(Directory {
                    desc,
                    node,
                    buffer,
                    mapping: None,
                    length: query.Length,
                    flags: volinfo::flags(&(*v).params),
                    retry: false,
                })
            })();
            let request = match result {
                Ok(x) => x,
                Err(s) => {
                    resources::release(node, FULL);
                    return Err(s);
                }
            };
            resources::set_owner(node, FULL, irp.cast());
            if let Err((s, _)) = transport::post(
                device,
                ptr::addr_of_mut!((*v).queue).cast(),
                irp,
                request,
                0,
                false,
            ) {
                resources::release_owner(node, FULL, irp.cast());
                return Err(s);
            }
            Ok((PENDING, 0))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn format() -> Format {
        Format {
            class: 12,
            offset: false,
            single: false,
            ea: false,
        }
    }
    #[test]
    fn filtered_pages_do_not_turn_first_miss_into_no_more_files() {
        let mut page = [0u8; 112];
        page[0] = 106;
        page[104] = b'A';
        let mut cursor = Cursor::new();
        let mut out = [0u8; 32];
        cursor.restart(Some(&[b'Z' as u16])).unwrap();
        assert_eq!(
            cursor.copy(&page, &mut out, format(), |_, _| Ok(false)),
            Ok((POST, 0))
        );
        assert_ne!(cursor.marker_len, 0);
        assert_eq!(
            cursor.copy(&[], &mut out, format(), |_, _| Ok(false)),
            Err(NOT_FOUND)
        );
        assert_eq!(cursor.terminal_status(), NOT_FOUND);
        cursor.restart(None).unwrap();
        assert_eq!(
            cursor.copy(&page, &mut out, format(), |_, _| Ok(true)),
            Ok((SUCCESS, 14))
        );
        assert_eq!(
            cursor.copy(&[], &mut out, format(), |_, _| Ok(true)),
            Err(NO_MORE)
        );
        cursor.restart(None).unwrap();
        assert_eq!(
            cursor.copy(&[0, 0], &mut out, format(), |_, _| Ok(false)),
            Err(NOT_FOUND)
        );
    }
    #[test]
    fn filter_retry_and_marker_boundary() {
        let mut page = [0u8; 224];
        for (i, chunk) in page.as_chunks_mut::<112>().0.iter_mut().enumerate() {
            chunk[0] = 106;
            chunk[104] = 65 + i as u8;
        }
        let mut cursor = Cursor::new();
        cursor.restart(Some(&[42])).unwrap();
        let mut out = [0; 32];
        assert_eq!(
            cursor.copy(&page, &mut out, format(), |_, _| Ok(false)),
            Ok((POST, 0))
        );
        assert_eq!(cursor.marker[0], 66);
        cursor.restart(None).unwrap();
        assert_eq!(
            cursor.copy(&page, &mut out[..16], format(), |_, _| Ok(true)),
            Ok((SUCCESS, 14))
        );
        assert_eq!(cursor.marker[0], 65);
        assert_eq!(
            cursor.copy(&page[112..], &mut out, format(), |_, _| Ok(true)),
            Ok((SUCCESS, 14))
        );
        assert_eq!(cursor.marker[0], 66);
        assert_eq!(
            cursor.copy(&[0, 0], &mut out, format(), |_, _| Ok(true)),
            Err(NO_MORE)
        );
        cursor.restart(None).unwrap();
        assert_eq!(
            cursor.copy(&page, &mut out, format(), |_, _| Ok(true)),
            Ok((SUCCESS, 30))
        );
        assert_eq!(out[0], 16);
        assert_eq!(out[28], 66);
    }
}
