//! WinFsp x64 transaction records. Parse copied kernel buffers only.
use crate::status::*;
use core::num::NonZeroU64;
pub const REQUEST: usize = 88;
pub const RESPONSE: usize = 128;
pub const REQUEST_MAX: usize = 16320;
pub const RESPONSE_MAX: usize = 16384;
pub const BATCH_MIN: usize = 65536;
pub const PAYLOAD: usize = 16;
pub const WRITE_SIZE: usize = 40;

pub(crate) fn get<const N: usize>(b: &[u8], offset: usize) -> [u8; N] {
    // Internal offsets are constants bounded by each record's minimum size.
    *b[offset..].first_chunk().unwrap()
}
pub(crate) fn put(b: &mut [u8], offset: usize, v: &[u8]) {
    b[offset..offset + v.len()].copy_from_slice(v);
}

pub fn validate_buffers(input: usize, output: usize, batch: bool) -> Result<(), Status> {
    if input != 0 && input < RESPONSE {
        return Err(INVALID_PARAMETER);
    }
    if output != 0 && output < if batch { BATCH_MIN } else { REQUEST_MAX } {
        return Err(BUFFER_TOO_SMALL);
    }
    Ok(())
}

pub struct Reply<'a> {
    pub kind: u32,
    pub hint: Option<NonZeroU64>,
    pub information: u32,
    pub status: Status,
    frame: &'a [u8],
}

impl<'a> Reply<'a> {
    /// Validated record, excluding any alignment padding after Size.
    pub fn frame(&self) -> &'a [u8] {
        self.frame
    }
    pub fn consume(buf: &'a [u8]) -> Result<(Self, &'a [u8]), Status> {
        let header = buf.get(..RESPONSE).ok_or(INVALID_PARAMETER)?;
        let size = u16::from_le_bytes(get(header, 2)) as usize;
        if !(RESPONSE..=RESPONSE_MAX).contains(&size) {
            return Err(INVALID_PARAMETER);
        }
        let (aligned, tail) = buf
            .split_at_checked(size.next_multiple_of(8))
            .ok_or(INVALID_PARAMETER)?;
        let frame = &aligned[..size];
        Ok((
            Self {
                kind: u32::from_le_bytes(get(frame, 4)),
                hint: NonZeroU64::new(u64::from_le_bytes(get(frame, 8))),
                information: u32::from_le_bytes(get(frame, 16)),
                status: Status::from_reply(u32::from_le_bytes(get(frame, 20))),
                frame,
            },
            tail,
        ))
    }

    pub fn data(&self, offset: u16, size: u16) -> Result<&'a [u8], Status> {
        let start = RESPONSE + offset as usize;
        self.frame
            .get(start..start + size as usize)
            .ok_or(INVALID_PARAMETER)
    }
    pub(crate) fn write_file_size(&self) -> u64 {
        u64::from_le_bytes(get(self.frame, WRITE_SIZE))
    }
    /// Bind a copied record to the expected operation after queue lookup.
    pub fn response(&self, kind: u32) -> Result<crate::ops::Response<'a>, Status> {
        crate::ops::Response::parse(self.frame, kind, self.hint.ok_or(INVALID_PARAMETER)?)
    }
}

/// Byte buffer for a fixed-size request. The driver's internal request prefix
/// is separate from the user-mode record and must never be sent.
#[derive(Debug, PartialEq, Eq)]
#[repr(C, align(8))]
pub struct Request(pub [u8; REQUEST]);
impl Request {
    pub(crate) fn new(kind: u32, hint: NonZeroU64, node: u64, handle: u64) -> Self {
        let mut buf = [0; REQUEST];
        put(&mut buf, 2, &(REQUEST as u16).to_le_bytes());
        put(&mut buf, 4, &kind.to_le_bytes());
        put(&mut buf, 8, &hint.get().to_le_bytes());
        put(&mut buf, PAYLOAD, &node.to_le_bytes());
        put(&mut buf, 24, &handle.to_le_bytes());
        Self(buf)
    }
    pub fn flush(hint: NonZeroU64, file: Option<(u64, u64)>) -> Self {
        let (node, handle) = file.unwrap_or_default();
        Self::new(11, hint, node, handle)
    }
    pub fn close(hint: NonZeroU64, node: u64, handle: u64) -> Self {
        Self::new(4, hint, node, handle)
    }
}
