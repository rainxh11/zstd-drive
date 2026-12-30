//! Read/write dispatch, transfer encoding and completion rules from read.c and write.c.
use crate::{
    status::*,
    wire::{Reply, Request, put},
};
use core::num::NonZeroU64;
pub const PAGING_IO: u32 = 2;
pub const NO_CACHE: u32 = 1;
pub const MDL_COMPLETE: u8 = 4;
pub const CACHE_SUPPORTED: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Operation {
    Read = 5,
    Write = 6,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    CompleteMdl,
    Empty,
    Cached,
    Direct,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Buffer {
    Process,
    ReadOnlyMapping,
}
#[derive(Clone, Copy, Debug)]
pub struct Transfer {
    pub op: Operation,
    pub offset: u64,
    pub length: u32,
    pub key: u32,
    pub flags: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Effects {
    pub bytes: u32,
    pub current_offset: Option<u64>,
    pub modified: bool,
    pub new_size: Option<u64>,
}

impl Transfer {
    pub fn route(
        &self,
        valid_file: bool,
        directory: bool,
        minor: u8,
        file_flags: u32,
    ) -> Result<Route, Status> {
        if !valid_file {
            return Err(INVALID_DEVICE_REQUEST);
        }
        if minor & MDL_COMPLETE != 0 {
            return Ok(Route::CompleteMdl);
        }
        if directory {
            return Err(INVALID_PARAMETER);
        }
        if self.length == 0 {
            return Ok(Route::Empty);
        }
        if file_flags & CACHE_SUPPORTED != 0 && self.flags & (PAGING_IO | NO_CACHE) == 0 {
            return Ok(Route::Cached);
        }
        if self.append() && self.paging() {
            return Err(INVALID_PARAMETER);
        }
        Ok(Route::Direct)
    }
    fn paging(&self) -> bool {
        self.flags & PAGING_IO != 0
    }
    fn append(&self) -> bool {
        self.op == Operation::Write && self.offset == u64::MAX
    }
    pub fn buffer(&self) -> Buffer {
        if self.op == Operation::Read || self.length <= 65536 {
            Buffer::Process
        } else {
            Buffer::ReadOnlyMapping
        }
    }
    /// Cached read bounds and cached write extension. File size is sampled under the main resource.
    pub fn cached_range(&self, file_size: u64) -> Result<core::ops::Range<u64>, Status> {
        let start = if self.append() {
            file_size
        } else {
            self.offset
        };
        if self.op == Operation::Read {
            if start >= file_size {
                return Err(END_OF_FILE);
            }
            return Ok(start..start + (file_size - start).min(self.length as u64));
        }
        let end = start
            .checked_add(self.length as u64)
            .filter(|end| *end <= i64::MAX as u64)
            .ok_or(INVALID_PARAMETER)?;
        Ok(start..end)
    }
    pub fn encode(
        &self,
        hint: NonZeroU64,
        node: u64,
        handle: u64,
        address: NonZeroU64,
    ) -> Result<Request, Status> {
        if self.append() && self.paging() {
            return Err(INVALID_PARAMETER);
        }
        let mut request = Request::new(self.op as u32, hint, node, handle);
        let out = &mut request.0;
        put(out, 32, &address.get().to_le_bytes());
        put(out, 40, &self.offset.to_le_bytes());
        put(out, 48, &self.length.to_le_bytes());
        put(out, 52, &self.key.to_le_bytes());
        out[56] = u8::from(self.op == Operation::Write && self.paging());
        Ok(request)
    }
    /// Only after the queue resolves the hint. Copy-back and OS metadata updates
    /// are left to the IRP owner after validating the returned byte count.
    pub fn complete(
        &self,
        reply: &Reply<'_>,
        top_level: bool,
        synchronous: bool,
    ) -> Result<Effects, Status> {
        if !reply.status.success() {
            return Err(reply.status);
        }
        if reply.kind != self.op as u32 || reply.information > self.length {
            return Err(INTERNAL_ERROR);
        }
        let write = top_level && self.op == Operation::Write;
        let current_offset = if top_level && synchronous && !self.paging() {
            Some(if self.append() {
                reply.write_file_size()
            } else {
                self.offset
                    .checked_add(reply.information.into())
                    .ok_or(INTERNAL_ERROR)?
            })
        } else {
            None
        };
        Ok(Effects {
            bytes: reply.information,
            current_offset,
            modified: write && !self.paging(),
            new_size: write.then(|| reply.write_file_size()),
        })
    }
}
