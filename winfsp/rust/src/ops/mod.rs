//! Allocation-free WinFsp 2.2 x64 operation transaction records.
//!
//! These types marshal copied, validated kernel buffers. The caller owns all
//! referenced mappings and is responsible for access checks and IRP state.
use crate::{
    status::{BUFFER_TOO_SMALL, INTERNAL_ERROR, INVALID_PARAMETER, Status},
    wire,
};
use core::num::NonZeroU64;

pub const REQUEST_HEADER: usize = wire::REQUEST;
pub const RESPONSE_HEADER: usize = wire::RESPONSE;
pub const REQUEST_MAX: usize = wire::REQUEST_MAX;
pub const RESPONSE_MAX: usize = wire::RESPONSE_MAX;
pub const CREATE: u32 = 1;
pub const OVERWRITE: u32 = 2;
pub const CLEANUP: u32 = 3;
pub const CLOSE: u32 = 4;
pub const QUERY_INFORMATION: u32 = 7;
pub const SET_INFORMATION: u32 = 8;
pub const QUERY_EA: u32 = 9;
pub const SET_EA: u32 = 10;
pub const QUERY_VOLUME: u32 = 12;
pub const SET_VOLUME: u32 = 13;
pub const QUERY_DIRECTORY: u32 = 14;
pub const QUERY_SECURITY: u32 = 19;
pub const SET_SECURITY: u32 = 20;
pub const QUERY_STREAM: u32 = 21;

fn p16(b: &mut [u8], n: usize, v: u16) {
    b[n..n + 2].copy_from_slice(&v.to_le_bytes());
}
fn p32(b: &mut [u8], n: usize, v: u32) {
    b[n..n + 4].copy_from_slice(&v.to_le_bytes());
}
fn p64(b: &mut [u8], n: usize, v: u64) {
    b[n..n + 8].copy_from_slice(&v.to_le_bytes());
}
fn u16at(b: &[u8], n: usize) -> u16 {
    u16::from_le_bytes([b[n], b[n + 1]])
}
fn u32at(b: &[u8], n: usize) -> u32 {
    u32::from_le_bytes(b[n..n + 4].try_into().unwrap())
}
fn u64at(b: &[u8], n: usize) -> u64 {
    u64::from_le_bytes(b[n..n + 8].try_into().unwrap())
}

/// Request memory must remain available until it has been copied to the queue.
pub struct RequestBuilder<'a> {
    buf: &'a mut [u8],
    len: usize,
}
impl<'a> RequestBuilder<'a> {
    pub fn new(buf: &'a mut [u8], kind: u32, hint: NonZeroU64) -> Result<Self, Status> {
        if buf.len() < REQUEST_HEADER {
            return Err(BUFFER_TOO_SMALL);
        }
        if !(1..=21).contains(&kind) {
            return Err(INVALID_PARAMETER);
        }
        buf[..REQUEST_HEADER].fill(0);
        p32(buf, 4, kind);
        p64(buf, 8, hint.get());
        Ok(Self {
            buf,
            len: REQUEST_HEADER,
        })
    }
    fn expect(&self, kind: u32) -> Result<(), Status> {
        if u32at(self.buf, 4) == kind {
            Ok(())
        } else {
            Err(INVALID_PARAMETER)
        }
    }
    pub fn contexts(&mut self, node: u64, handle: u64) -> &mut Self {
        p64(self.buf, 16, node);
        p64(self.buf, 24, handle);
        self
    }
    /// Append a payload and set its TRANSACT_BUF descriptor. `align` is 1 or 8.
    fn payload(&mut self, field: usize, data: &[u8], align: usize) -> Result<(), Status> {
        if data.is_empty() {
            p32(self.buf, field, 0);
            return Ok(());
        }
        let start = (self.len + align - 1) & !(align - 1);
        let end = start.checked_add(data.len()).ok_or(INVALID_PARAMETER)?;
        if end > REQUEST_MAX || end > self.buf.len() || data.len() > u16::MAX as usize {
            return Err(BUFFER_TOO_SMALL);
        }
        self.buf[self.len..start].fill(0);
        self.buf[start..end].copy_from_slice(data);
        p16(self.buf, field, (start - REQUEST_HEADER) as u16);
        p16(self.buf, field + 2, data.len() as u16);
        self.len = end;
        Ok(())
    }
    /// UTF-16LE payloads must contain their terminating UTF-16 NUL.
    fn text(&mut self, field: usize, text: &[u8], align: usize) -> Result<(), Status> {
        if text.len() < 2 || !text.len().is_multiple_of(2) || !text.ends_with(&[0, 0]) {
            return Err(INVALID_PARAMETER);
        }
        self.payload(field, text, align)
    }
    pub fn file_name(&mut self, name: &[u8]) -> Result<&mut Self, Status> {
        self.text(80, name, 1)?;
        Ok(self)
    }
    pub fn create(&mut self, c: Create<'_>) -> Result<&mut Self, Status> {
        self.expect(CREATE)?;
        self.file_name(c.name)?;
        p32(self.buf, 16, c.options);
        p32(self.buf, 20, c.attributes);
        p64(self.buf, 32, c.allocation_size);
        p64(self.buf, 40, c.access_token);
        p32(self.buf, 48, c.desired_access);
        p32(self.buf, 52, c.granted_access);
        p32(self.buf, 56, c.share_access);
        p32(self.buf, 64, c.flags);
        p16(self.buf, 72, c.named_stream);
        self.payload(24, c.security_descriptor, 8)?;
        self.payload(60, c.extra, 8)?;
        Ok(self)
    }
    pub fn overwrite(
        &mut self,
        attributes: u32,
        allocation_size: u64,
        supersede: bool,
        ea: &[u8],
    ) -> Result<&mut Self, Status> {
        self.expect(OVERWRITE)?;
        p32(self.buf, 32, attributes);
        p64(self.buf, 40, allocation_size);
        p32(self.buf, 48, supersede as u32);
        self.payload(52, ea, 1)?;
        Ok(self)
    }
    pub fn cleanup(&mut self, flags: u32, name: &[u8]) -> Result<&mut Self, Status> {
        self.expect(CLEANUP)?;
        if flags & !63 != 0 {
            return Err(INVALID_PARAMETER);
        }
        p32(self.buf, 32, flags);
        if !name.is_empty() {
            self.file_name(name)?;
        }
        Ok(self)
    }
    pub fn set_information(&mut self, info: SetInformation<'_>) -> Result<&mut Self, Status> {
        self.expect(SET_INFORMATION)?;
        match info {
            SetInformation::Allocation(v) => {
                p32(self.buf, 32, 19);
                p64(self.buf, 40, v);
            }
            SetInformation::EndOfFile(v) => {
                p32(self.buf, 32, 20);
                p64(self.buf, 40, v);
            }
            SetInformation::Basic {
                attributes,
                creation,
                access,
                write,
                change,
            } => {
                p32(self.buf, 32, 4);
                p32(self.buf, 40, attributes);
                p64(self.buf, 48, creation);
                p64(self.buf, 56, access);
                p64(self.buf, 64, write);
                p64(self.buf, 72, change);
            }
            SetInformation::Disposition(delete) => {
                p32(self.buf, 32, 13);
                p32(self.buf, 40, delete as u32);
            }
            SetInformation::DispositionEx(flags) => {
                p32(self.buf, 32, 64);
                p32(self.buf, 40, flags);
            }
            SetInformation::Rename { name, token, flags } => {
                p32(self.buf, 32, if flags.is_some() { 65 } else { 10 });
                self.text(40, name, 1)?;
                p64(self.buf, 48, token);
                if let Some(flags) = flags {
                    p32(self.buf, 56, flags);
                }
            }
        };
        Ok(self)
    }
    pub fn set_ea(&mut self, ea: &[u8]) -> Result<&mut Self, Status> {
        self.expect(SET_EA)?;
        self.payload(32, ea, 1)?;
        Ok(self)
    }
    pub fn set_security(&mut self, information: u32, sd: &[u8]) -> Result<&mut Self, Status> {
        self.expect(SET_SECURITY)?;
        p32(self.buf, 32, information);
        self.payload(36, sd, 1)?;
        Ok(self)
    }
    pub fn set_volume_label(&mut self, label: &[u8]) -> Result<&mut Self, Status> {
        self.expect(SET_VOLUME)?;
        p32(self.buf, 16, 2);
        self.text(20, label, 1)?;
        Ok(self)
    }
    pub fn query_directory(
        &mut self,
        address: NonZeroU64,
        length: u32,
        pattern: Option<&[u8]>,
        marker: Option<&[u8]>,
        flags: u32,
    ) -> Result<&mut Self, Status> {
        self.expect(QUERY_DIRECTORY)?;
        if flags & !3 != 0 {
            return Err(INVALID_PARAMETER);
        }
        p64(self.buf, 32, address.get());
        p32(self.buf, 40, length);
        p32(self.buf, 52, flags);
        if let Some(p) = pattern {
            self.text(44, p, 1)?;
        }
        if let Some(m) = marker {
            self.text(48, m, 1)?;
        }
        Ok(self)
    }
    pub fn finish(self) -> &'a [u8] {
        p16(self.buf, 2, self.len as u16);
        &mut self.buf[..self.len]
    }
}

pub struct Create<'a> {
    pub name: &'a [u8],
    pub options: u32,
    pub attributes: u32,
    pub allocation_size: u64,
    pub access_token: u64,
    pub desired_access: u32,
    pub granted_access: u32,
    pub share_access: u32,
    pub flags: u32,
    pub named_stream: u16,
    pub security_descriptor: &'a [u8],
    pub extra: &'a [u8],
}
pub enum SetInformation<'a> {
    Allocation(u64),
    EndOfFile(u64),
    Basic {
        attributes: u32,
        creation: u64,
        access: u64,
        write: u64,
        change: u64,
    },
    Disposition(bool),
    DispositionEx(u32),
    Rename {
        name: &'a [u8],
        token: u64,
        flags: Option<u32>,
    },
}

/// A validated single response. `parse` also checks the expected request identity.
pub struct Response<'a> {
    pub kind: u32,
    frame: &'a [u8],
    pub status: Status,
    pub information: u32,
}
impl<'a> Response<'a> {
    pub fn parse(buf: &'a [u8], kind: u32, hint: NonZeroU64) -> Result<Self, Status> {
        if buf.len() < RESPONSE_HEADER {
            return Err(INVALID_PARAMETER);
        }
        let size = u16at(buf, 2) as usize;
        if !(RESPONSE_HEADER..=RESPONSE_MAX).contains(&size)
            || size > buf.len()
            || u32at(buf, 4) != kind
            || u64at(buf, 8) != hint.get()
        {
            return Err(INVALID_PARAMETER);
        }
        Ok(Self {
            kind,
            frame: &buf[..size],
            status: Status::from_reply(u32at(buf, 20)),
            information: u32at(buf, 16),
        })
    }
    pub fn payload(&self, descriptor_offset: usize) -> Result<&'a [u8], Status> {
        if descriptor_offset
            .checked_add(4)
            .filter(|x| *x <= RESPONSE_HEADER)
            .is_none()
        {
            return Err(INVALID_PARAMETER);
        }
        let start = RESPONSE_HEADER + u16at(self.frame, descriptor_offset) as usize;
        let end = start + u16at(self.frame, descriptor_offset + 2) as usize;
        self.frame.get(start..end).ok_or(INTERNAL_ERROR)
    }
    pub fn file_info(&self, offset: usize) -> Result<FileInfo, Status> {
        if offset
            .checked_add(72)
            .filter(|x| *x <= RESPONSE_HEADER)
            .is_none()
        {
            return Err(INVALID_PARAMETER);
        }
        let b = &self.frame[offset..];
        Ok(FileInfo {
            attributes: u32at(b, 0),
            reparse_tag: u32at(b, 4),
            allocation_size: u64at(b, 8),
            file_size: u64at(b, 16),
            creation_time: u64at(b, 24),
            last_access_time: u64at(b, 32),
            last_write_time: u64at(b, 40),
            change_time: u64at(b, 48),
            index_number: u64at(b, 56),
            hard_links: u32at(b, 64),
            ea_size: u32at(b, 68),
        })
    }
    pub fn opened_contexts(&self) -> (u64, u64, u32) {
        (
            u64at(self.frame, 24),
            u64at(self.frame, 32),
            u32at(self.frame, 40),
        )
    }
    pub fn check_transfer(&self, capacity: usize) -> Result<usize, Status> {
        let n = self.information as usize;
        if n > capacity {
            Err(INTERNAL_ERROR)
        } else {
            Ok(n)
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileInfo {
    pub attributes: u32,
    pub reparse_tag: u32,
    pub allocation_size: u64,
    pub file_size: u64,
    pub creation_time: u64,
    pub last_access_time: u64,
    pub last_write_time: u64,
    pub change_time: u64,
    pub index_number: u64,
    pub hard_links: u32,
    pub ea_size: u32,
}

/// Walks aligned WinFsp directory or stream records in a copied response.
/// A zero size is the protocol end marker; malformed/truncated records fail.
pub struct Records<'a> {
    remaining: &'a [u8],
    header: usize,
    done: bool,
}
impl<'a> Records<'a> {
    pub fn directories(buf: &'a [u8]) -> Self {
        Self {
            remaining: buf,
            header: 104,
            done: false,
        }
    }
    pub fn streams(buf: &'a [u8]) -> Self {
        Self {
            remaining: buf,
            header: 24,
            done: false,
        }
    }
    pub fn next_record(&mut self) -> Result<Option<&'a [u8]>, Status> {
        if self.done || self.remaining.is_empty() {
            return Ok(None);
        }
        if self.remaining.len() < 2 {
            self.done = true;
            return Err(INTERNAL_ERROR);
        }
        let size = u16at(self.remaining, 0) as usize;
        if size == 0 {
            self.done = true;
            return Ok(None);
        }
        if size < self.header
            || size > self.remaining.len()
            || !(size - self.header).is_multiple_of(2)
        {
            self.done = true;
            return Err(INTERNAL_ERROR);
        }
        let item = &self.remaining[..size];
        let aligned = (size + 7) & !7;
        if aligned > self.remaining.len() {
            if size != self.remaining.len() {
                self.done = true;
                return Err(INTERNAL_ERROR);
            }
            self.remaining = &[];
        } else {
            self.remaining = &self.remaining[aligned..];
        }
        Ok(Some(item))
    }
}

/// Result of copying records to an NT query buffer. `consumed` excludes a
/// directory entry that did not fit after earlier entries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyResult {
    pub status: Status,
    pub written: usize,
    pub consumed: usize,
}

/// Convert pre-filtered WinFsp directory records to an NT directory class.
/// Pattern matching and marker advancement belong to the caller's file state.
pub fn copy_directory(
    input: &[u8],
    output: &mut [u8],
    class: u32,
    single: bool,
    return_ea: bool,
) -> Result<CopyResult, Status> {
    let base = match class {
        1 => 64,
        2 => 68,
        3 => 94,
        12 => 12,
        37 => 104,
        38 => 80,
        _ => return Err(INVALID_PARAMETER),
    };
    let mut records = Records::directories(input);
    let mut written = 0usize;
    let mut consumed = 0usize;
    let mut prev = None;
    let mut status = crate::status::SUCCESS;
    loop {
        let before = records.remaining.len();
        let Some(rec) = records.next_record()? else {
            break;
        };
        let name = &rec[104..];
        let start = if written == 0 { 0 } else { (written + 7) & !7 };
        if start
            .checked_add(base)
            .filter(|n| *n <= output.len())
            .is_none()
        {
            if written == 0 {
                return Err(BUFFER_TOO_SMALL);
            }
            break;
        }
        let available = output.len() - start - base;
        if name.len() > available && written != 0 {
            break;
        }
        let copy = name.len().min(available);
        output[written..start + base].fill(0);
        if let Some(p) = prev {
            p32(output, p, (start - p) as u32);
        }
        p32(
            output,
            start + if class == 12 { 8 } else { 60 },
            name.len() as u32,
        );
        if class != 12 {
            for (dest, src) in [(8, 32), (16, 40), (24, 48), (32, 56), (40, 24), (48, 16)] {
                p64(output, start + dest, u64at(rec, src));
            }
            let attr = u32at(rec, 8);
            p32(output, start + 56, if attr == 0 { 0x80 } else { attr });
            if matches!(class, 2 | 3 | 37 | 38) {
                let ea = if attr & 0x400 != 0 {
                    u32at(rec, 12)
                } else if return_ea {
                    let n = u32at(rec, 76);
                    if n == 0 { 0 } else { n.wrapping_add(4) }
                } else {
                    0
                };
                p32(output, start + 64, ea);
            }
            if class == 37 {
                p64(output, start + 96, u64at(rec, 64));
            }
            if class == 38 {
                p64(output, start + 72, u64at(rec, 64));
            }
        }
        output[start + base..start + base + copy].copy_from_slice(&name[..copy]);
        written = start + base + copy;
        prev = Some(start);
        consumed += before - records.remaining.len();
        if copy < name.len() {
            status = crate::status::BUFFER_OVERFLOW;
            break;
        }
        if single {
            break;
        }
    }
    Ok(CopyResult {
        status,
        written,
        consumed,
    })
}

/// Convert WinFsp stream records to FILE_STREAM_INFORMATION records.
pub fn copy_streams(input: &[u8], output: &mut [u8]) -> Result<CopyResult, Status> {
    const PREFIX: &[u8] = b":\0";
    const SUFFIX: &[u8] = b":\0$\0D\0A\0T\0A\0";
    let mut records = Records::streams(input);
    let mut written = 0usize;
    let mut consumed = 0usize;
    let mut prev = None;
    let mut status = crate::status::SUCCESS;
    loop {
        let before = records.remaining.len();
        let Some(rec) = records.next_record()? else {
            break;
        };
        let start = if written == 0 { 0 } else { (written + 7) & !7 };
        if start
            .checked_add(24)
            .filter(|n| *n <= output.len())
            .is_none()
        {
            if written == 0 {
                return Err(BUFFER_TOO_SMALL);
            }
            status = crate::status::BUFFER_OVERFLOW;
            break;
        }
        let name = &rec[24..];
        let total = PREFIX.len() + name.len() + SUFFIX.len();
        let copy = total.min(output.len() - start - 24);
        output[written..start + 24].fill(0);
        if let Some(p) = prev {
            p32(output, p, (start - p) as u32);
        }
        p32(output, start + 4, total as u32);
        p64(output, start + 8, u64at(rec, 8));
        p64(output, start + 16, u64at(rec, 16));
        let mut pos = 0;
        for segment in [PREFIX, name, SUFFIX] {
            let n = segment.len().min(copy - pos);
            output[start + 24 + pos..start + 24 + pos + n].copy_from_slice(&segment[..n]);
            pos += n;
        }
        written = start + 24 + copy;
        prev = Some(start);
        consumed += before - records.remaining.len();
        if copy < total {
            status = crate::status::BUFFER_OVERFLOW;
            break;
        }
    }
    Ok(CopyResult {
        status,
        written,
        consumed,
    })
}

/// Node and handle state needed for local NT file-information classes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileState {
    pub index_number: u64,
    pub delete_pending: bool,
    pub directory: bool,
    pub position: u64,
    pub extended_attributes: bool,
}
/// Fill one fixed-size NT file-information structure. The returned length is
/// the exact WDK structure size; unsupported classes return INVALID_PARAMETER.
pub fn copy_file_information(
    class: u32,
    info: &FileInfo,
    state: FileState,
    out: &mut [u8],
) -> Result<usize, Status> {
    let size = match class {
        4 => 40,
        5 => 24,
        6 => 8,
        7 => 4,
        14 => 8,
        34 => 56,
        35 => 8,
        68 => 72,
        70 => 96,
        _ => return Err(INVALID_PARAMETER),
    };
    if out.len() < size {
        return Err(BUFFER_TOO_SMALL);
    }
    out[..size].fill(0);
    let attr = if info.attributes == 0 {
        0x80
    } else {
        info.attributes
    };
    match class {
        4 => {
            p64(out, 0, info.creation_time);
            p64(out, 8, info.last_access_time);
            p64(out, 16, info.last_write_time);
            p64(out, 24, info.change_time);
            p32(out, 32, attr);
        }
        5 => {
            p64(out, 0, info.allocation_size);
            p64(out, 8, info.file_size);
            p32(out, 16, 1);
            out[20] = state.delete_pending as u8;
            out[21] = state.directory as u8;
        }
        6 => p64(out, 0, state.index_number),
        7 => {
            let ea = if state.extended_attributes {
                info.ea_size
            } else {
                0
            };
            p32(out, 0, if ea == 0 { 0 } else { ea.wrapping_add(4) });
        }
        14 => p64(out, 0, state.position),
        34 => {
            p64(out, 0, info.creation_time);
            p64(out, 8, info.last_access_time);
            p64(out, 16, info.last_write_time);
            p64(out, 24, info.change_time);
            p64(out, 32, info.allocation_size);
            p64(out, 40, info.file_size);
            p32(out, 48, attr);
        }
        35 => {
            p32(out, 0, attr);
            p32(out, 4, info.reparse_tag);
        }
        68 | 70 => {
            p64(out, 0, state.index_number);
            p64(out, 8, info.creation_time);
            p64(out, 16, info.last_access_time);
            p64(out, 24, info.last_write_time);
            p64(out, 32, info.change_time);
            p64(out, 40, info.allocation_size);
            p64(out, 48, info.file_size);
            p32(out, 56, attr);
            p32(out, 60, info.reparse_tag);
            p32(out, 64, 1);
        }
        _ => unreachable!(),
    }
    Ok(size)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VolumeGeometry {
    pub sector_size: u32,
    pub sectors_per_allocation_unit: u32,
    pub creation_time: u64,
    pub serial_number: u32,
}
/// Parse the fixed volume-info union in a query/set-volume response.
pub struct VolumeInfo<'a> {
    pub total_size: u64,
    pub free_size: u64,
    pub label: &'a [u8],
}
impl<'a> Response<'a> {
    pub fn volume_info(&self) -> Result<VolumeInfo<'a>, Status> {
        let n = u16at(self.frame, 40) as usize;
        if n > 64 || !n.is_multiple_of(2) {
            return Err(INTERNAL_ERROR);
        }
        Ok(VolumeInfo {
            total_size: u64at(self.frame, 24),
            free_size: u64at(self.frame, 32),
            label: &self.frame[42..42 + n],
        })
    }
}
/// Fill FileFsVolumeInformation, FileFsSizeInformation or
/// FileFsFullSizeInformation using the caller's validated volume parameters.
pub fn copy_volume_information(
    class: u32,
    info: &VolumeInfo<'_>,
    geometry: VolumeGeometry,
    output: &mut [u8],
) -> Result<CopyResult, Status> {
    let min = match class {
        1 => 24,
        3 => 24,
        7 => 32,
        _ => return Err(INVALID_PARAMETER),
    };
    if output.len() < min {
        return Err(BUFFER_TOO_SMALL);
    }
    output[..min].fill(0);
    if class == 1 {
        if info.label.len() > 64 || !info.label.len().is_multiple_of(2) {
            return Err(INVALID_PARAMETER);
        }
        p64(output, 0, geometry.creation_time);
        p32(output, 8, geometry.serial_number);
        p32(output, 12, info.label.len() as u32);
        let n = info.label.len().min(output.len() - 18);
        output[18..18 + n].copy_from_slice(&info.label[..n]);
        return Ok(CopyResult {
            status: if n < info.label.len() {
                crate::status::BUFFER_OVERFLOW
            } else {
                crate::status::SUCCESS
            },
            written: 18 + n,
            consumed: 0,
        });
    }
    let unit = (geometry.sector_size as u64)
        .checked_mul(geometry.sectors_per_allocation_unit as u64)
        .filter(|n| *n != 0)
        .ok_or(INVALID_PARAMETER)?;
    p64(output, 0, info.total_size / unit);
    p64(output, 8, info.free_size / unit);
    let offset = if class == 7 {
        p64(output, 16, info.free_size / unit);
        24
    } else {
        16
    };
    p32(output, offset, geometry.sectors_per_allocation_unit);
    p32(output, offset + 4, geometry.sector_size);
    Ok(CopyResult {
        status: crate::status::SUCCESS,
        written: min,
        consumed: 0,
    })
}

/// Validated FILE_FULL_EA_INFORMATION chain. Names and values are borrowed;
/// case folding and EA name legality remain OS policy decisions.
pub struct EaEntries<'a> {
    rest: &'a [u8],
    done: bool,
    provider: bool,
}
pub struct EaEntry<'a> {
    pub flags: u8,
    pub name: &'a [u8],
    pub value: &'a [u8],
}
impl<'a> EaEntries<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self {
            rest: buf,
            done: false,
            provider: false,
        }
    }
    /// FspFileSystemAddEa can leave the final aligned record size in
    /// NextEntryOffset when replying, even without trailing padding.
    pub fn from_provider(buf: &'a [u8]) -> Self {
        Self {
            provider: true,
            ..Self::new(buf)
        }
    }
    pub fn remaining(&self) -> usize {
        self.rest.len()
    }
    pub fn next_entry(&mut self) -> Result<Option<EaEntry<'a>>, Status> {
        if self.done || self.rest.is_empty() {
            return Ok(None);
        }
        if self.rest.len() < 9 {
            self.done = true;
            return Err(INTERNAL_ERROR);
        }
        let next = u32at(self.rest, 0) as usize;
        let name_len = self.rest[5] as usize;
        let value_len = u16at(self.rest, 6) as usize;
        let end = 8 + name_len + 1 + value_len;
        let last = next == 0
            || (self.provider && next >= self.rest.len() && next == end.next_multiple_of(4));
        if end > self.rest.len()
            || self.rest[8 + name_len] != 0
            || (!last && (!next.is_multiple_of(4) || next < end || next >= self.rest.len()))
        {
            self.done = true;
            return Err(INTERNAL_ERROR);
        }
        let entry = EaEntry {
            flags: self.rest[4],
            name: &self.rest[8..8 + name_len],
            value: &self.rest[9 + name_len..end],
        };
        if last {
            self.done = true;
            self.rest = &[];
        } else {
            self.rest = &self.rest[next..];
        }
        Ok(Some(entry))
    }
}

/// Check that the offsets, SIDs and ACL entry extents of a self-relative
/// SECURITY_DESCRIPTOR stay within the captured buffer. Windows security APIs
/// still decide whether the descriptor and requested access are permissible.
pub fn validate_security_descriptor(sd: &[u8]) -> Result<(), Status> {
    if sd.len() < 20 || sd[0] != 1 || u16at(sd, 2) & 0x8000 == 0 {
        return Err(INVALID_PARAMETER);
    }
    for field in [4, 8] {
        let offset = u32at(sd, field) as usize;
        if offset == 0 {
            continue;
        }
        let sid = sd.get(offset..).ok_or(INVALID_PARAMETER)?;
        if !offset.is_multiple_of(4)
            || sid.len() < 8
            || sid[0] != 1
            || sid[1] > 15
            || sid.len() < 8 + 4 * sid[1] as usize
        {
            return Err(INVALID_PARAMETER);
        }
    }
    for (field, present) in [(12, 0x10), (16, 0x04)] {
        let offset = u32at(sd, field) as usize;
        if offset == 0 {
            continue;
        }
        if u16at(sd, 2) & present == 0 || !offset.is_multiple_of(4) {
            return Err(INVALID_PARAMETER);
        }
        let acl = sd.get(offset..).ok_or(INVALID_PARAMETER)?;
        if acl.len() < 8 || !matches!(acl[0], 2 | 4) {
            return Err(INVALID_PARAMETER);
        }
        let size = u16at(acl, 2) as usize;
        if size < 8 || size > acl.len() {
            return Err(INVALID_PARAMETER);
        }
        let count = u16at(acl, 4) as usize;
        let mut cursor = 8;
        for _ in 0..count {
            if cursor + 4 > size {
                return Err(INVALID_PARAMETER);
            }
            let n = u16at(acl, cursor + 2) as usize;
            if n < 4 || !n.is_multiple_of(4) || cursor + n > size {
                return Err(INVALID_PARAMETER);
            }
            cursor += n;
        }
    }
    Ok(())
}

/// Decoded successful create/open result. This is not yet an opened kernel
/// file object: share access, security, cache and node state must be committed
/// by the caller only after its native checks succeed.
pub struct Opened<'a> {
    pub node_context: u64,
    pub handle_context: u64,
    pub granted_access: u32,
    pub info: FileInfo,
    pub name: &'a [u8],
    pub security_descriptor: &'a [u8],
    pub disable_cache: bool,
    pub has_security_descriptor: bool,
}
impl<'a> Response<'a> {
    pub fn opened(&self) -> Result<Opened<'a>, Status> {
        if self.kind != CREATE || self.status != crate::status::SUCCESS || self.information > 5 {
            return Err(INVALID_PARAMETER);
        }
        let name = self.payload(120)?;
        // Upstream ignores an out-of-bounds optional security descriptor.
        let security_descriptor = self.payload(44).unwrap_or(&[]);
        if name.len() % 2 != 0 {
            return Err(INTERNAL_ERROR);
        }
        let flags = u32at(self.frame, 124);
        Ok(Opened {
            node_context: u64at(self.frame, 24),
            handle_context: u64at(self.frame, 32),
            granted_access: u32at(self.frame, 40),
            info: self.file_info(48)?,
            name,
            security_descriptor,
            disable_cache: flags & 1 != 0,
            has_security_descriptor: flags & 2 != 0,
        })
    }
}

/// Which response is being applied while the caller holds the node lock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileCompletion {
    Open,
    Overwrite,
    Query { version: u32 },
    SetBasic,
    SetAllocation,
    SetEndOfFile,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileCompletionEffect {
    pub updated: bool,
    pub file_modified: bool,
    pub clear_streams: bool,
    pub invalidate_ea: bool,
}
impl FileInfo {
    fn node_info(self) -> crate::nodes::FileInfo {
        crate::nodes::FileInfo {
            allocation_size: self.allocation_size,
            file_size: self.file_size,
            attributes: self.attributes,
            reparse_tag: self.reparse_tag,
            creation_time: self.creation_time,
            last_access_time: self.last_access_time,
            last_write_time: self.last_write_time,
            change_time: self.change_time,
            ea_size: self.ea_size,
        }
    }
}
/// Apply metadata from a completed operation. Caller holds the file-node lock
/// and handles native cache updates, oplocks, notifications and descriptor/EA
/// ownership. `clear_streams`/`invalidate_ea` are work for that caller.
pub fn apply_file_completion(
    response: &Response<'_>,
    node: &mut crate::nodes::Node,
    operation: FileCompletion,
    unit: u64,
    expires: u64,
    main_file: bool,
    extended_attributes: bool,
) -> Result<FileCompletionEffect, Status> {
    let expected = match operation {
        FileCompletion::Open => CREATE,
        FileCompletion::Overwrite => OVERWRITE,
        FileCompletion::Query { .. } => QUERY_INFORMATION,
        FileCompletion::SetBasic | FileCompletion::SetAllocation | FileCompletion::SetEndOfFile => {
            SET_INFORMATION
        }
    };
    if response.kind != expected {
        return Err(INVALID_PARAMETER);
    }
    if !response.status.success() {
        return Err(response.status);
    }
    let info = if operation == FileCompletion::Open {
        response.opened()?.info
    } else {
        response.file_info(24)?
    };
    let info = info.node_info();
    let truncate = matches!(
        operation,
        FileCompletion::Overwrite | FileCompletion::SetAllocation | FileCompletion::SetEndOfFile
    ) || operation == FileCompletion::Open && response.information == 2;
    let updated = match operation {
        FileCompletion::Open if node.opens == 0 => return Err(INVALID_PARAMETER),
        FileCompletion::Open if node.opens > 1 => {
            if truncate {
                if unit == 0 {
                    return Err(INVALID_PARAMETER);
                }
                let size = info.allocation_size.max(info.file_size);
                let rem = size % unit;
                let allocation = if rem == 0 {
                    size
                } else {
                    size.checked_add(unit - rem).ok_or(INVALID_PARAMETER)?
                };
                if node.info.allocation_size != allocation || node.info.file_size != info.file_size
                {
                    node.truncate_on_close = true;
                }
            }
            false
        }
        FileCompletion::Query { version } => node.try_set_info(version, info, unit, expires)?,
        _ => {
            node.set_info(info, unit, expires, truncate)?;
            true
        }
    };
    let overwrite = operation == FileCompletion::Overwrite;
    Ok(FileCompletionEffect {
        updated,
        file_modified: matches!(
            operation,
            FileCompletion::SetAllocation | FileCompletion::SetEndOfFile
        ),
        clear_streams: overwrite && main_file,
        invalidate_ea: overwrite && main_file && extended_attributes,
    })
}

/// Copy an indexed query of full EA records. `upcase` must implement the
/// Windows EA-name folding policy, or be the identity for case-preserved EAs.
pub fn copy_ea_index(
    input: &[u8],
    output: &mut [u8],
    index: u32,
    index_specified: bool,
    single: bool,
    mut upcase: impl FnMut(u8) -> u8,
) -> Result<(CopyResult, u32), Status> {
    const NONEXISTENT: Status = Status(0xc0000051);
    const NO_EAS: Status = Status(0xc0000052);
    const NO_MORE: Status = Status(0x80000012);
    if index_specified && index == 0 {
        return Ok((
            CopyResult {
                status: NONEXISTENT,
                written: 0,
                consumed: 0,
            },
            index,
        ));
    }
    let mut it = EaEntries::from_provider(input);
    let mut current = 1u32;
    while current < index {
        if it.next_entry()?.is_none() {
            return Ok((
                CopyResult {
                    status: NONEXISTENT,
                    written: 0,
                    consumed: input.len(),
                },
                index,
            ));
        }
        current += 1;
    }
    let mut written = 0usize;
    let mut previous = None;
    let mut consumed = 0usize;
    let mut copied = false;
    loop {
        let before = it.rest.len();
        let Some(entry) = it.next_entry()? else {
            let status = if copied {
                crate::status::SUCCESS
            } else if index_specified {
                NO_MORE
            } else if current == 1 {
                NO_EAS
            } else {
                NO_MORE
            };
            return Ok((
                CopyResult {
                    status,
                    written,
                    consumed,
                },
                if copied { current } else { index },
            ));
        };
        let size = 9 + entry.name.len() + entry.value.len();
        let start = if written == 0 { 0 } else { (written + 3) & !3 };
        if start
            .checked_add(size)
            .filter(|end| *end <= output.len())
            .is_none()
        {
            if !copied {
                return Err(BUFFER_TOO_SMALL);
            }
            return Ok((
                CopyResult {
                    status: crate::status::BUFFER_OVERFLOW,
                    written,
                    consumed,
                },
                current,
            ));
        }
        output[written..start + size].fill(0);
        if let Some(prev) = previous {
            p32(output, prev, (start - prev) as u32);
        }
        output[start + 4] = entry.flags;
        output[start + 5] = entry.name.len() as u8;
        p16(output, start + 6, entry.value.len() as u16);
        for (out, c) in output[start + 8..start + 8 + entry.name.len()]
            .iter_mut()
            .zip(entry.name)
        {
            *out = upcase(*c);
        }
        output[start + 9 + entry.name.len()..start + size].copy_from_slice(entry.value);
        written = start + size;
        previous = Some(start);
        copied = true;
        consumed += before - it.rest.len();
        current = current.checked_add(1).ok_or(INVALID_PARAMETER)?;
        if single {
            return Ok((
                CopyResult {
                    status: crate::status::SUCCESS,
                    written,
                    consumed,
                },
                current,
            ));
        }
    }
}

/// Copy the optional create descriptor into caller-owned node security storage.
/// The C driver silently ignores absent, disallowed or invalid descriptors.
/// Call only while holding the node lock and when `node.opens == 1`.
/// Returns `None` when the open must not replace cached security.
pub fn copy_open_security(
    opened: &Opened<'_>,
    accepts_security: bool,
    node: &crate::nodes::Node,
    dest: &mut [u8],
) -> Result<Option<usize>, Status> {
    if node.opens == 0 {
        return Err(INVALID_PARAMETER);
    }
    if node.opens > 1
        || !accepts_security
        || !opened.has_security_descriptor
        || opened.security_descriptor.is_empty()
        || validate_security_descriptor(opened.security_descriptor).is_err()
    {
        return Ok(None);
    }
    if dest.len() < opened.security_descriptor.len() {
        return Err(BUFFER_TOO_SMALL);
    }
    let size = opened.security_descriptor.len();
    dest[..size].copy_from_slice(opened.security_descriptor);
    Ok(Some(size))
}

/// Mark open named-stream nodes delete-pending after their main file is
/// overwritten. The caller must hold the context-table and rename locks and
/// supply exactly the main file's stream nodes, excluding the main node and
/// descendants in subdirectories. Closed stream nodes are left unchanged.
pub fn mark_overwritten_streams(streams: &mut [&mut crate::nodes::Node]) -> usize {
    let mut changed = 0;
    for node in streams {
        if node.handles > 0 {
            node.delete_pending = true;
            changed += 1;
        }
    }
    changed
}

impl<'a> Response<'a> {
    /// Decode the self-relative descriptor returned by a set-security response.
    /// A missing or invalid descriptor tells the caller to invalidate its cache.
    /// WinFsp's security completion uses the buffer base, ignoring the offset.
    pub fn set_security_descriptor(&self) -> Result<Option<&'a [u8]>, Status> {
        if self.kind != SET_SECURITY {
            return Err(INVALID_PARAMETER);
        }
        if !self.status.success() {
            return Err(self.status);
        }
        let n = u16at(self.frame, 26) as usize;
        if n == 0 {
            return Ok(None);
        }
        let Some(sd) = self.frame.get(RESPONSE_HEADER..RESPONSE_HEADER + n) else {
            return Ok(None);
        };
        if validate_security_descriptor(sd).is_err() {
            return Ok(None);
        }
        Ok(Some(sd))
    }
}
