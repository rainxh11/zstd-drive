//! One prepared noncached transfer through the WinFsp transaction protocol.
//! OS-specific probing, worker deferral and page locking must be finished
//! before enqueueing. Keep user mappings alive in T until completion returns it.
use crate::{
    ioq::Queue,
    status::*,
    transfer::{Effects, Transfer},
    wire::*,
};
use core::num::NonZeroU64;

pub struct Prepared<T> {
    pub owner: T,
    transfer: Transfer,
    req: Request,
    synchronous: bool,
    top_level: bool,
}

impl<T> Prepared<T> {
    /// Reject invalid transfers before any earlier item can be published.
    pub fn new(
        owner: T,
        transfer: Transfer,
        file: (u64, u64),
        address: NonZeroU64,
        synchronous: bool,
        top_level: bool,
    ) -> Result<Self, (Status, T)> {
        match transfer.encode(NonZeroU64::MIN, file.0, file.1, address) {
            Ok(req) => Ok(Self {
                owner,
                transfer,
                req,
                synchronous,
                top_level,
            }),
            Err(status) => Err((status, owner)),
        }
    }
}

pub struct Completion<T> {
    pub owner: T,
    pub effects: Result<Effects, Status>,
}

/// The caller holds exclusive queue access only during selection and encoding.
/// The buffer is preallocated and resident. Never copy to user space under lock.
pub fn produce<T>(
    q: &mut Queue<'_, Prepared<T>>,
    output: &mut [u8],
    batch: bool,
) -> Result<usize, Status> {
    validate_buffers(0, output.len(), batch)?;
    if q.stopped() {
        return Err(CANCELLED);
    }
    let mut written = 0;
    while output.len() - written >= REQUEST_MAX {
        let Some((hint, p)) = q.start(None) else {
            break;
        };
        put(&mut p.req.0, 8, &hint.get().to_le_bytes());
        output[written..written + REQUEST].copy_from_slice(&p.req.0);
        written += REQUEST;
        if !batch {
            break;
        }
    }
    Ok(written)
}

/// Returns one previously owned transfer exactly once. A late or unknown hint
/// must never be cast back into a pointer or end the remaining batch.
pub fn complete<T>(q: &mut Queue<'_, Prepared<T>>, reply: &Reply<'_>) -> Option<Completion<T>> {
    let p = q.finish(reply.hint?)?;
    let effects = p.transfer.complete(reply, p.top_level, p.synchronous);
    Some(Completion {
        owner: p.owner,
        effects,
    })
}
