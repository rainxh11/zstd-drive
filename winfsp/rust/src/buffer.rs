//! Resource ownership and error translations for util.c, read.c, write.c
//! and wq.c. All operations passed here must already be non-raising. This
//! module handles *returned* failures. It cannot intercept Windows exceptions.
use crate::{
    irp::{READ, WRITE},
    status::*,
};

pub const INVALID_USER_BUFFER: Status = Status(0xc00000e8);
pub const DIRECTORY_CONTROL: u8 = 12;
pub const MDL: u8 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fault {
    pub status: Status,
    pub expected: bool,
}

impl Fault {
    pub fn buffer_status(self) -> Status {
        if self.expected {
            INVALID_USER_BUFFER
        } else {
            self.status
        }
    }
}

pub fn security_status(result: Result<Status, Fault>) -> Status {
    match result.unwrap_or_else(Fault::buffer_status) {
        BUFFER_TOO_SMALL => BUFFER_OVERFLOW,
        other => other,
    }
}

pub fn access(major: u8, minor: u8) -> Option<Access> {
    match major {
        DIRECTORY_CONTROL => Some(Access::Write),
        READ if minor & MDL == 0 => Some(Access::Write),
        WRITE if minor & MDL == 0 => Some(Access::Read),
        _ => None,
    }
}

/// The IRP owns previously attached memory descriptors. Attach a new
/// descriptor only after a successful probe. On error the allocation token
/// must release the unattached descriptor on drop.
pub fn lock_for_worker<M>(
    attached: &mut Option<M>,
    major: u8,
    minor: u8,
    length: u32,
    allocate: impl FnOnce(u32) -> Option<M>,
    lock: impl FnOnce(&mut M, Access) -> Result<(), Fault>,
) -> Result<(), Status> {
    let Some(op) = access(major, minor) else {
        return Ok(());
    };
    if length == 0 || attached.is_some() {
        return Ok(());
    }
    let mut descriptor = allocate(length).ok_or(INSUFFICIENT_RESOURCES)?;
    lock(&mut descriptor, op).map_err(Fault::buffer_status)?;
    *attached = Some(descriptor);
    Ok(())
}

/// A write-through mapping can only be published after copying into the
/// dispatcher's process buffer. The local token releases the buffer on failure.
pub fn prepare_write<B>(
    allocated: Result<B, Status>,
    copy: impl FnOnce(&mut B) -> Result<(), Fault>,
) -> Result<B, Status> {
    let mut buffer = allocated?;
    copy(&mut buffer).map_err(Fault::buffer_status)?;
    Ok(buffer)
}

/// Unmap before dropping the process reference. If attached to another
/// process, detach before dropping either the reference or the safe MDL.
/// Consume all resources even when a completion has no bytes to transfer.
pub fn release_mapping<P, B, M, R, A>(
    process: P,
    buffer: B,
    safe_mdl: M,
    resource: R,
    attach_if_needed: impl FnOnce(&P) -> Option<A>,
    unmap: impl FnOnce(B, &M),
) {
    let guard = attach_if_needed(&process);
    unmap(buffer, &safe_mdl);
    drop(guard);
    drop(process);
    drop(safe_mdl);
    drop(resource);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoStatus {
    pub status: Status,
    pub information: usize,
}
impl IoStatus {
    pub fn cache_copy(&mut self, copy: Result<bool, Status>) -> Status {
        match copy {
            Ok(true) => SUCCESS,
            Ok(false) => PENDING,
            Err(status) => {
                self.information = 0;
                self.status = status;
                status
            }
        }
    }
}

pub fn finish_mdl_write<M>(
    chain: M,
    complete: impl FnOnce(M) -> Result<(), (M, Status)>,
    abort: impl FnOnce(M),
) -> Status {
    match complete(chain) {
        Ok(()) => SUCCESS,
        Err((chain, status)) => {
            abort(chain);
            status
        }
    }
}
