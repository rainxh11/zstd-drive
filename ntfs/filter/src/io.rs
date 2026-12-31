//! Only handles reissued for our private tag enter this path. No codec,
//! blocking on user pages, or user pointers cross the Filter Manager port.
use super::cache::{self, Probe};
use super::*;
use core::ptr::{copy_nonoverlapping, read_unaligned};
use zd_wire::cache::FileKey;
const POOL: u32 = u32::from_le_bytes(*b"ZdIO");
const PAGED: u64 = 0x100;
const NON_PAGED: u64 = 0x40;
const DISCONNECTED: i32 = 0xc000009du32 as i32;
const INVALID: i32 = 0xc000000du32 as i32;
const RESOURCES: i32 = 0xc000009au32 as i32;
const FAILED: i32 = 0xc000003eu32 as i32;
const EOF: i32 = 0xc0000011u32 as i32;
const UNSUPPORTED: i32 = 0xc00000bbu32 as i32;
const STOPPING: usize = 1 << 63;

static OPEN: AtomicUsize = AtomicUsize::new(0);
pub fn begin_unload() -> bool {
    OPEN.compare_exchange(0, STOPPING, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

struct Pool(*mut u8);
impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { ExFreePoolWithTag(self.0.cast(), POOL) }
    }
}
impl Pool {
    fn new(n: usize) -> Result<Self, i32> {
        let p = unsafe { ExAllocatePool2(PAGED, n as u64, POOL) };
        if p.is_null() {
            Err(RESOURCES)
        } else {
            Ok(Self(p.cast()))
        }
    }
}
struct Handle {
    key: FileKey,
    name: *mut u8,
    n: usize,
}
unsafe extern "C" fn release(p: PFLT_CONTEXT, _: u16) {
    unsafe {
        let c = &mut *p.cast::<Handle>();
        if !c.name.is_null() {
            ExFreePoolWithTag(c.name.cast(), POOL);
        }
        OPEN.fetch_sub(1, Ordering::Release);
    }
}

pub static mut CONTEXTS: [FLT_CONTEXT_REGISTRATION; 2] = [
    FLT_CONTEXT_REGISTRATION {
        ContextType: FLT_STREAMHANDLE_CONTEXT as u16,
        ContextCleanupCallback: Some(release),
        Size: size_of::<Handle>() as u64,
        PoolTag: POOL,
        ..unsafe { zeroed() }
    },
    FLT_CONTEXT_REGISTRATION {
        ContextType: FLT_CONTEXT_END as u16,
        ..unsafe { zeroed() }
    },
];

unsafe fn context(name: PFLT_FILE_NAME_INFORMATION, id: [u8; 32]) -> Result<PFLT_CONTEXT, i32> {
    unsafe {
        let name = &(*name).Name;
        let n = name.Length as usize;
        if n == 0 || n > MAX_NAME * 2 || !n.is_multiple_of(2) {
            return Err(INVALID);
        }
        OPEN.try_update(Ordering::AcqRel, Ordering::Acquire, |x| {
            (x < STOPPING).then_some(x + 1)
        })
        .map_err(|_| DISCONNECTED)?;
        let mut p = null_mut();
        let status = FltAllocateContext(
            FILTER,
            FLT_STREAMHANDLE_CONTEXT as u16,
            size_of::<Handle>() as u64,
            _POOL_TYPE_NonPagedPoolNx,
            &mut p,
        );
        if status < 0 {
            OPEN.fetch_sub(1, Ordering::Release);
            return Err(status);
        }
        let copy = ExAllocatePool2(NON_PAGED, n as u64, POOL).cast::<u8>();
        p.cast::<Handle>().write(Handle {
            key: FileKey {
                id,
                ..Default::default()
            },
            name: copy,
            n,
        });
        if copy.is_null() {
            FltReleaseContext(p);
            return Err(RESOURCES);
        }
        copy_nonoverlapping(name.Buffer.cast(), copy, n);
        Ok(p)
    }
}
unsafe fn finish(data: PFLT_CALLBACK_DATA, status: i32, bytes: usize) -> i32 {
    unsafe {
        (*data).IoStatus.__bindgen_anon_1.Status = status;
        (*data).IoStatus.Information = bytes as u64;
    }
    4
}

pub unsafe fn open(
    data: PFLT_CALLBACK_DATA,
    objects: PCFLT_RELATED_OBJECTS,
    name: PFLT_FILE_NAME_INFORMATION,
) {
    unsafe {
        let tag = (*data).TagData;
        let body = tag.cast::<u8>().add(24);
        if (*tag).TagDataLength as usize != PAYLOAD_BYTES
            || read_unaligned(body.cast::<[u8; 8]>()) != INDEX_MAGIC
        {
            return;
        }
        let id = read_unaligned(body.add(24).cast::<[u8; 32]>());
        let opts = (*(*data).Iopb).Parameters.Create.Options;
        let disposition = opts >> 24;
        // Never allow the reissue to replace, create, or truncate a placeholder.
        if !matches!(disposition, 1 | 3 | 4 | 5) {
            return;
        }
        let Ok(c) = context(name, id) else { return };
        let instance = (*objects).Instance;
        let file = (*objects).FileObject;
        (*(*data).Iopb).Parameters.Create.Options =
            (opts & 0xffffff) | FILE_OPEN_REPARSE_POINT | (1 << 24);
        FltSetCallbackDataDirty(data);
        FltReissueSynchronousIo(instance, data);
        if (*data).IoStatus.__bindgen_anon_1.Status == 0 {
            // A concurrent replacement between creates must not inherit the old index.
            let mut actual = [0u8; 24 + PAYLOAD_BYTES];
            let mut used = 0;
            let mut status = FltFsControlFile(
                instance,
                file,
                0x900a8,
                null_mut(),
                0,
                actual.as_mut_ptr().cast(),
                actual.len() as u32,
                &mut used,
            );
            if status == 0
                && (used as usize != actual.len()
                    || actual[..4] != TAG.to_le_bytes()
                    || actual[8..24] != GUID
                    || actual[24..32] != INDEX_MAGIC
                    || actual[48..] != id)
            {
                status = FAILED;
            }
            if status == 0 {
                let key = &mut (*c.cast::<Handle>()).key;
                key.instance = instance as usize;
                status = FltQueryInformationFile(
                    instance,
                    file,
                    addr_of_mut!(key.inode).cast(),
                    8,
                    6,
                    &mut used,
                );
                if status == 0 && (used != 8 || key.inode == 0) {
                    status = FAILED
                }
            }
            if status == 0 {
                status = FltSetStreamHandleContext(instance, file, 1, c, null_mut());
            }
            if status == 0 && disposition >= 4 {
                status = resize(&*c.cast::<Handle>(), objects, 0, RESIZE)
                    .err()
                    .unwrap_or(0);
                if status == 0 {
                    (*data).IoStatus.Information = 3;
                }
            }
            if status != 0 {
                FltCancelFileOpen(instance, file);
                finish(data, if status < 0 { status } else { FAILED }, 0);
            }
        }
        FltReleaseContext(c);
    }
}

pub unsafe fn hint(name: PFLT_FILE_NAME_INFORMATION) {
    unsafe {
        let s = &(*name).Name;
        notify(s.Buffer.cast(), s.Length as usize, DIRTY, [0; 32]);
    }
}
pub unsafe fn close(objects: PCFLT_RELATED_OBJECTS) -> bool {
    unsafe {
        if OPEN.load(Ordering::Acquire) == 0 {
            return false;
        }
        let mut ctx = null_mut();
        if FltGetStreamHandleContext((*objects).Instance, (*objects).FileObject, &mut ctx) < 0 {
            return false;
        }
        let c = &*ctx.cast::<Handle>();
        notify(c.name, c.n, CLOSE, c.key.id);
        FltReleaseContext(ctx);
        true
    }
}
unsafe fn notify(name: *mut u8, n: usize, op: u32, id: [u8; 32]) {
    unsafe {
        if n == 0 || n > MAX_NAME * 2 {
            return;
        }
        if let Ok(pkt) = Pool::new(HEADER + n) {
            pkt.0.cast::<Request>().write(Request {
                op,
                id,
                namesize: n as u32,
                ..zeroed()
            });
            copy_nonoverlapping(name, pkt.0.add(HEADER), n);
            let mut time = LARGE_INTEGER { QuadPart: -10_000 };
            FltSendMessage(
                FILTER,
                addr_of_mut!(CLIENT),
                pkt.0.cast(),
                (HEADER + n) as u32,
                null_mut(),
                null_mut(),
                &mut time,
            );
        }
    }
}

struct Reply {
    _memory: Pool,
    payload: *const u8,
    eof: u64,
    len: usize,
}
// One IPC request covers up to four consecutive blocks. Return the committed
// logical EOF and exact byte count, including short reads in the final block.
unsafe fn exchange(
    c: &Handle,
    op: u32,
    offset: u64,
    buf: *mut u8,
    count: usize,
) -> Result<Reply, i32> {
    unsafe {
        if WORKER.load(Ordering::Acquire) == 0 {
            return Err(DISCONNECTED);
        }
        let input = HEADER + c.n + if op == WRITE { count } else { 0 };
        let output = RESPONSE + if op == READ { count } else { 0 };
        let memory = Pool::new(input + output + 7)?;
        let msg = memory.0;
        let reply = msg.add((input + 7) & !7);
        msg.cast::<Request>().write(Request {
            op,
            offset,
            count: count as u32,
            id: c.key.id,
            namesize: c.n as u32,
            reserved: 0,
        });
        copy_nonoverlapping(c.name, msg.add(HEADER), c.n);
        if op == WRITE {
            copy_nonoverlapping(buf, msg.add(HEADER + c.n), count)
        }
        let mut length = output as u32;
        let mut timeout = LARGE_INTEGER {
            QuadPart: -100_000_000,
        };
        let status = FltSendMessage(
            FILTER,
            addr_of_mut!(CLIENT),
            msg.cast(),
            input as u32,
            reply.cast(),
            &mut length,
            &mut timeout,
        );
        // A timed-out writer could still publish after this callback returns.
        // Drop every page and bypass caching until the next configuration.
        if op != READ && status == 0x102 {
            cache::shutdown();
        }
        if status != 0 || (length as usize) < RESPONSE {
            return Err(if status < 0 { status } else { FAILED });
        }
        let eof = reply.cast::<u64>().read();
        let n = reply.add(8).cast::<u64>().read() as usize;
        if eof > LIMIT || n > count {
            return Err(FAILED);
        }
        if op == READ {
            if length as usize != RESPONSE + n
                || n != (eof.saturating_sub(offset) as usize).min(count)
            {
                return Err(FAILED);
            }
        } else if n != count {
            return Err(FAILED);
        }
        Ok(Reply {
            _memory: memory,
            payload: reply.add(RESPONSE),
            eof,
            len: n,
        })
    }
}

unsafe fn set_eof(o: PCFLT_RELATED_OBJECTS, mut eof: u64) -> Result<(), i32> {
    unsafe {
        let status = FltSetInformationFile(
            (*o).Instance,
            (*o).FileObject,
            addr_of_mut!(eof).cast(),
            8,
            20,
        );
        if status < 0 {
            return Err(status);
        }
        Ok(())
    }
}
unsafe fn resize(c: &Handle, o: PCFLT_RELATED_OBJECTS, size: u64, op: u32) -> Result<(), i32> {
    unsafe {
        if size > LIMIT {
            return Err(INVALID);
        }
        cache::mutation(&c.key, op, size, 0, || {
            let response = exchange(c, op, size, null_mut(), 0)?;
            set_eof(o, response.eof)
        })
    }
}

unsafe fn read(c: &Handle, pos: u64, dst: *mut u8, n: usize) -> Result<usize, i32> {
    unsafe {
        let mut done = 0;
        while done < n {
            let p = pos + done as u64;
            let target = dst.add(done);
            let left = n - done;
            let skip = p as usize % BLOCK;
            match cache::probe(&c.key, p, target, left) {
                Probe::Bypass => {
                    let r = exchange(c, READ, p, null_mut(), left)?;
                    copy_nonoverlapping(r.payload, target, r.len);
                    done += r.len;
                    break;
                }
                Probe::Hit(take) => {
                    done += take;
                    if take < left.min(BLOCK - skip) {
                        break;
                    }
                }
                Probe::Miss { token, bytes } => {
                    let start = p - skip as u64;
                    let r = exchange(c, READ, start, null_mut(), bytes)?;
                    let data = core::slice::from_raw_parts(r.payload, r.len);
                    cache::fill(c.key, start, token, data);
                    let take = left.min(r.len.saturating_sub(skip));
                    if take > 0 {
                        copy_nonoverlapping(r.payload.add(skip), target, take);
                    }
                    done += take;
                    if r.len < bytes {
                        break;
                    }
                }
            }
        }
        Ok(done)
    }
}
unsafe fn buffer(d: PFLT_CALLBACK_DATA, n: usize) -> Result<*mut u8, i32> {
    unsafe {
        let iopb = (*d).Iopb;
        // Read and Write have identical Length, buffer, and MDL offsets.
        if (*d).Flags & 8 != 0 {
            let p = (*iopb).Parameters.Read.ReadBuffer;
            return if p.is_null() {
                Err(INVALID)
            } else {
                Ok(p.cast())
            };
        }
        if (*iopb).Parameters.Read.MdlAddress.is_null() {
            let status = FltLockUserBuffer(d);
            if status < 0 {
                return Err(status);
            }
        }
        let mdl = (*iopb).Parameters.Read.MdlAddress;
        if mdl.is_null() || !(*mdl).Next.is_null() || ((*mdl).ByteCount as usize) < n {
            return Err(INVALID);
        }
        // MmGetSystemAddressForMdlSafe, with MdlMappingNoExecute.
        let p = if (*mdl).MdlFlags & 5 != 0 {
            (*mdl).MappedSystemVa
        } else {
            MmMapLockedPagesSpecifyCache(
                mdl,
                0,
                _MEMORY_CACHING_TYPE_MmCached,
                null_mut(),
                0,
                0x40000010,
            )
        };
        if p.is_null() {
            Err(RESOURCES)
        } else {
            Ok(p.cast())
        }
    }
}

unsafe fn transfer(
    c: &Handle,
    d: PFLT_CALLBACK_DATA,
    o: PCFLT_RELATED_OBJECTS,
    write: bool,
) -> Result<usize, i32> {
    unsafe {
        let io = &*(*d).Iopb;
        let file = (*o).FileObject;
        let n = io.Parameters.Read.Length as usize;
        if n == 0 {
            return Ok(0);
        }
        if io.MinorFunction != 0 || io.IrpFlags & 2 != 0 {
            return Err(UNSUPPORTED);
        }
        let mut pos = io.Parameters.Read.ByteOffset.QuadPart as u64;
        if pos == u64::MAX - 1 {
            pos = (*file).CurrentByteOffset.QuadPart as u64;
        }
        if pos > i64::MAX as u64 && !(write && pos == APPEND) {
            return Err(INVALID);
        }
        if write && pos != APPEND && pos.saturating_add(n as u64) > LIMIT {
            return Err(INVALID);
        }
        let ptr = buffer(d, n)?;
        let mut done = 0;
        while done < n {
            let take = (n - done).min(MAX_IO);
            if write {
                let res = cache::mutation(&c.key, WRITE, pos, take, || {
                    exchange(c, WRITE, pos, ptr.add(done), take)
                })?;
                let (end, written) = (res.eof, res.len);
                pos = if pos == APPEND {
                    end
                } else {
                    pos + written as u64
                };
                if pos == end {
                    set_eof(o, end)?
                }
                done += written;
            } else {
                let got = read(c, pos, ptr.add(done), take)?;
                done += got;
                pos += got as u64;
                if got < take {
                    break;
                }
            }
        }
        if done == 0 {
            return Err(EOF);
        }
        if (*file).Flags & 2 != 0 {
            (*file).CurrentByteOffset.QuadPart = pos as i64
        }
        Ok(done)
    }
}

pub unsafe extern "C" fn dispatch(
    d: PFLT_CALLBACK_DATA,
    o: PCFLT_RELATED_OBJECTS,
    _: *mut PVOID,
) -> i32 {
    unsafe {
        if OPEN.load(Ordering::Acquire) == 0 || (*o).FileObject.is_null() {
            return 1;
        }
        let mut ctx = null_mut();
        if FltGetStreamHandleContext((*o).Instance, (*o).FileObject, &mut ctx) < 0 {
            return 1;
        }
        let c = &*ctx.cast::<Handle>();
        let io = &*(*d).Iopb;
        let op = io.MajorFunction;
        let result = if op == 255 {
            // A sparse backing stream must never be mapped as ordinary data.
            if io.Parameters.AcquireForSectionSynchronization.SyncType == 1 {
                finish(d, RESOURCES, 0)
            } else {
                1
            }
        } else if (*d).Flags & 2 != 0 {
            3
        }
        // FLT_PREOP_DISALLOW_FASTIO
        else if KeGetCurrentIrql() != 0 {
            finish(d, UNSUPPORTED, 0)
        } else if op == IRP_MJ_SET_INFORMATION as u8 {
            let set = io.Parameters.SetFileInformation;
            match set.FileInformationClass {
                19 | 20 if set.Length >= 8 && !set.InfoBuffer.is_null() => {
                    let size = read_unaligned(set.InfoBuffer.cast::<u64>());
                    finish(
                        d,
                        resize(
                            c,
                            o,
                            size,
                            if set.FileInformationClass == 19 {
                                ALLOCATION
                            } else {
                                RESIZE
                            },
                        )
                        .err()
                        .unwrap_or(0),
                        0,
                    )
                }
                10 | 19 | 20 | 39 | 56 | 65 | 66 => finish(d, UNSUPPORTED, 0),
                _ => 1,
            }
        } else if op == IRP_MJ_READ as u8 || op == IRP_MJ_WRITE as u8 {
            match transfer(c, d, o, op == IRP_MJ_WRITE as u8) {
                Ok(n) => finish(d, 0, n),
                Err(e) => finish(d, e, 0),
            }
        } else {
            finish(d, UNSUPPORTED, 0)
        };
        FltReleaseContext(ctx);
        result
    }
}
