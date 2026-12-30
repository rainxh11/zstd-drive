//! Directory state retained by a single open handle.
#[repr(C)]
pub struct Cursor {
    pattern: [u16; 256],
    pattern_len: u16,
    marker: [u16; 256],
    marker_len: u16,
    ended: bool,
    matched: bool,
    case_sensitive: bool,
    initialized: bool,
    pub ea: crate::ea::Enumeration,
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
            case_sensitive: false,
            initialized: false,
            ea: crate::ea::Enumeration::new(),
        }
    }
    /// Record the create request's effective case-sensitivity for this handle.
    pub fn set_case_sensitive(&mut self, value: bool) {
        self.case_sensitive = value;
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
fn validate_query(class: u32, length: usize) -> Result<(), Status> {
    let base = match class {
        1 => 64,
        2 => 68,
        3 => 94,
        12 => 12,
        37 => 104,
        38 => 80,
        _ => return Err(Status(0xc0000003)),
    };
    if length <= base {
        return Err(BUFFER_TOO_SMALL);
    }
    Ok(())
}
fn backend_query_length(exact: bool, max_component: u16) -> usize {
    if exact {
        (104 + usize::from(max_component) * 2)
            .next_multiple_of(8)
            .min(65536)
    } else {
        65536
    }
}
fn expression_copy(
    expression: &[u16],
    insensitive: bool,
    mut upcase: impl FnMut(u16) -> u16,
    output: &mut [u16; 256],
) -> usize {
    for (dst, &ch) in output.iter_mut().zip(expression) {
        *dst = if insensitive { upcase(ch) } else { ch };
    }
    expression.len()
}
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
        self.initialized = true;
        Ok(())
    }
    fn configure(
        &mut self,
        name: Option<&[u16]>,
        restart: bool,
        index: bool,
    ) -> Result<(), Status> {
        if !self.initialized {
            return self.restart(name);
        }
        if restart {
            return self.restart(name.filter(|n| !n.is_empty()));
        }
        if index && let Some(name) = name.filter(|n| !n.is_empty()) {
            if name.len() > 255 {
                return Err(INVALID_PARAMETER);
            }
            self.marker[..name.len()].copy_from_slice(name);
            self.marker[name.len()] = 0;
            self.marker_len = name.len() as u16;
            self.ended = false;
            self.matched = false;
        }
        Ok(())
    }
    fn is_wild(&self) -> bool {
        self.pattern_len == 0
            || self.pattern[..self.pattern_len as usize]
                .iter()
                .any(|&c| matches!(c, 0x2a | 0x3f | 0x3c | 0x3e | 0x22))
    }
    fn forwarded_pattern(&self, flags: u32) -> (bool, bool) {
        let exact = flags & (1 << 13) != 0 && !self.is_wild();
        let match_all = self.pattern_len == 0 || self.pattern[..self.pattern_len as usize] == [42];
        (exact || (flags & (1 << 11) != 0 && !match_all), exact)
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
        max_component: u16,
        query_length: usize,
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
            let n = reply.check_transfer(self.query_length)?;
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
                let insensitive = !cursor.case_sensitive;
                let result = cursor.copy(data, out, format, |pattern, name| {
                    if pattern.is_empty() || pattern == [42] {
                        return Ok(true);
                    }
                    let mut uppercase = [0u16; 256];
                    let length = expression_copy(
                        pattern,
                        insensitive,
                        |c| RtlUpcaseUnicodeChar(c),
                        &mut uppercase,
                    );
                    let mut expression = UNICODE_STRING {
                        Length: (length * 2) as u16,
                        MaximumLength: (length * 2) as u16,
                        Buffer: uppercase.as_mut_ptr(),
                    };
                    let mut path = UNICODE_STRING {
                        Length: name.len() as u16,
                        MaximumLength: name.len() as u16,
                        Buffer: name.as_ptr().cast_mut().cast(),
                    };
                    Ok(crate::seh::guarded::FsRtlIsNameInExpression(
                        &mut expression,
                        &mut path,
                        insensitive as u8,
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
                let (pass_pattern, exact) = cursor.forwarded_pattern(self.flags);
                self.query_length = backend_query_length(exact, self.max_component);
                // Upstream captures case-insensitive expressions in uppercase;
                // providers see that same expression, not the original spelling.
                let mut forwarded = [0u16; 256];
                if pass_pattern {
                    expression_copy(
                        &cursor.pattern[..cursor.pattern_len as usize],
                        !cursor.case_sensitive,
                        |c| RtlUpcaseUnicodeChar(c),
                        &mut forwarded,
                    );
                }
                let pattern = pass_pattern.then(|| {
                    slice::from_raw_parts(
                        forwarded.as_ptr().cast(),
                        2 * (cursor.pattern_len as usize + 1),
                    )
                });
                let mapping =
                    memory::Mapping::scratch(self.buffer.cast(), self.query_length as u32)?;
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
                    self.query_length as u32,
                    pattern,
                    marker,
                    u32::from(cursor.case_sensitive) | (u32::from(exact) << 1),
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
            validate_query(query.FileInformationClass as u32, query.Length as usize)?;
            memory::lock(irp, query.Length, Access::Write)?;
            if !resources::acquire(node, FULL, true, true) {
                return Err(INSUFFICIENT_RESOURCES);
            }
            let result = (|| {
                let c = &mut (*desc).directory;
                let name = if query.FileName.is_null() {
                    None
                } else {
                    let p = &*query.FileName;
                    if p.Length & 1 != 0
                        || p.Length > p.MaximumLength
                        || (p.Length != 0 && (p.Buffer.is_null() || !p.Buffer.is_aligned()))
                    {
                        return Err(INVALID_PARAMETER);
                    }
                    Some(if p.Length == 0 {
                        &[][..]
                    } else {
                        slice::from_raw_parts(p.Buffer, p.Length as usize / 2)
                    })
                };
                c.configure(
                    name,
                    (*sp).Flags & SL_RESTART_SCAN as u8 != 0,
                    (*sp).Flags & SL_INDEX_SPECIFIED as u8 != 0,
                )?;
                if c.ended {
                    return Err(c.terminal_status());
                }
                if c.matched && !c.is_wild() {
                    return Err(NO_MORE);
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
                    max_component: u16::from_le_bytes([
                        (*v).params.bytes()[6],
                        (*v).params.bytes()[7],
                    ]),
                    query_length: LIMIT,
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
    fn filename_lookup_forwards_exact_pattern_only_when_supported() {
        let mut c = Cursor::new();
        c.restart(Some(&[b'f' as u16, b'o' as u16, b'o' as u16]))
            .unwrap();
        assert_eq!(c.forwarded_pattern(0), (false, false));
        assert_eq!(c.forwarded_pattern(1 << 13), (true, true));
        c.restart(Some(&[b'f' as u16, b'*' as u16])).unwrap();
        assert_eq!(c.forwarded_pattern(1 << 13), (false, false));
        assert_eq!(c.forwarded_pattern(1 << 11), (true, false));
        c.restart(Some(&[b'*' as u16])).unwrap();
        assert_eq!(c.forwarded_pattern(1 << 11), (false, false));
        assert_eq!(backend_query_length(true, 255), 616);
        assert_eq!(backend_query_length(false, 255), 65536);
        assert_eq!(backend_query_length(true, u16::MAX), 65536);
    }
    #[test]
    fn query_format_and_buffer_are_validated_before_enumeration() {
        assert_eq!(validate_query(12, 12), Err(BUFFER_TOO_SMALL));
        assert_eq!(validate_query(12, 13), Ok(()));
        assert_eq!(validate_query(37, 104), Err(BUFFER_TOO_SMALL));
        assert_eq!(validate_query(37, 105), Ok(()));
        assert_eq!(validate_query(99, 1024), Err(Status(0xc0000003)));
    }
    #[test]
    fn index_marker_retains_pattern_and_restart_clears_match_state() {
        let mut c = Cursor::new();
        c.configure(Some(&[b'a' as u16, b'*' as u16]), false, false)
            .unwrap();
        c.matched = true;
        c.configure(Some(&[b'z' as u16]), false, true).unwrap();
        assert_eq!(
            &c.pattern[..c.pattern_len as usize],
            &[b'a' as u16, b'*' as u16]
        );
        assert_eq!(&c.marker[..c.marker_len as usize], &[b'z' as u16]);
        assert!(!c.matched);
        c.configure(Some(&[]), true, false).unwrap();
        assert_eq!(
            &c.pattern[..c.pattern_len as usize],
            &[b'a' as u16, b'*' as u16]
        );
        assert_eq!(c.marker_len, 0);
    }
    #[test]
    fn wildcard_expression_uses_open_case_mode() {
        let mut c = Cursor::new();
        let pattern = [b'a' as u16, b'*' as u16, 0x00e9];
        let mut result = [0u16; 256];
        let uppercase = |ch| match ch {
            0x61 => 0x41,
            0xe9 => 0xc9,
            _ => ch,
        };
        let n = expression_copy(&pattern, !c.case_sensitive, uppercase, &mut result);
        assert_eq!(&result[..n], &[0x41, 0x2a, 0xc9]);
        c.set_case_sensitive(true);
        let n = expression_copy(&pattern, !c.case_sensitive, uppercase, &mut result);
        assert_eq!(&result[..n], &pattern);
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
