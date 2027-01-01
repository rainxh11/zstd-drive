//! Only handles reissued for our private tag enter this path.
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
unsafe extern "system" {
    fn KeQueryInterruptTimePrecise(counter: *mut u64) -> u64;
}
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
        if s.Length > 0 && s.Length.is_multiple_of(2) && !s.Buffer.is_null() {
            jobs::hint(core::slice::from_raw_parts(s.Buffer, s.Length as usize / 2));
        }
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
        FltReleaseContext(ctx);
        true
    }
}
struct Reply {
    _memory: Pool,
    payload: *const u8,
    eof: u64,
    len: usize,
}
struct Operation<'a> {
    handle: &'a Handle,
    objects: PCFLT_RELATED_OBJECTS,
    op: u32,
    offset: u64,
    data: &'a mut [u8],
    result: KResult<(u64, usize)>,
}
unsafe extern "C" {
    fn zd_call(lane: u32, callback: unsafe extern "C" fn(PVOID), ctx: PVOID);
}
unsafe extern "C" fn execute(arg: PVOID) {
    let job = unsafe { &mut *arg.cast::<Operation>() };
    job.result = (|| {
        let h = job.handle;
        let path = unsafe { core::slice::from_raw_parts(h.name.cast::<u16>(), h.n / 2) };
        let ads = disk::File::open(path, if job.op == READ { 3 } else { 4 })?;
        if ads.info()?.id != h.key.inode {
            return Err(FAILED);
        }
        let idx = index::Index::load(&ads, h.key.id)?;
        match job.op {
            READ => Ok((idx.size, idx.read(&ads, job.offset, job.data)?)),
            ALLOCATION if job.offset >= idx.size => Ok((idx.size, 0)),
            WRITE | RESIZE | ALLOCATION => {
                let before = idx.size;
                let end = idx.change(&ads, job.offset, (job.op == WRITE).then_some(&*job.data))?;
                if before != end {
                    unsafe { set_eof(job.objects, end)? }
                }
                Ok((end, job.data.len()))
            }
            _ => Err(INVALID),
        }
    })();
}
// Execute below this filter in a system thread. A file always selects the
// same lane, serializing its read/modify/publish and append operations.
unsafe fn exchange(
    c: &Handle,
    objects: PCFLT_RELATED_OBJECTS,
    op: u32,
    offset: u64,
    buf: *mut u8,
    count: usize,
) -> Result<Reply, i32> {
    let memory = Pool::new(count.max(1))?;
    let data = unsafe { core::slice::from_raw_parts_mut(memory.0, count) };
    if op == WRITE {
        unsafe { copy_nonoverlapping(buf, data.as_mut_ptr(), count) }
    }
    let mut job = Operation {
        handle: c,
        objects,
        op,
        offset,
        data,
        result: Err(FAILED),
    };
    unsafe { zd_call(c.key.id[0] as u32, execute, addr_of_mut!(job).cast()) };
    let (eof, len) = job.result.inspect_err(|e| jobs::error(*e))?;
    Ok(Reply {
        payload: memory.0,
        _memory: memory,
        eof,
        len,
    })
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
            exchange(c, o, op, size, null_mut(), 0).map(|_| ())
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
                    let r = exchange(c, core::ptr::null(), READ, p, null_mut(), left)?;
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
                    let r = exchange(c, core::ptr::null(), READ, start, null_mut(), bytes)?;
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
                    exchange(c, o, WRITE, pos, ptr.add(done), take)
                })?;
                let (end, written) = (res.eof, res.len);
                pos = if pos == APPEND {
                    end
                } else {
                    pos + written as u64
                };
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
            let write = op == IRP_MJ_WRITE as u8;
            let mut counter = 0;
            let start = KeQueryInterruptTimePrecise(&mut counter);
            match transfer(c, d, o, write) {
                Ok(n) => {
                    cache::record(
                        write,
                        n,
                        KeQueryInterruptTimePrecise(&mut counter).saturating_sub(start),
                    );
                    finish(d, 0, n)
                }
                Err(e) => finish(d, e, 0),
            }
        } else {
            finish(d, UNSUPPORTED, 0)
        };
        FltReleaseContext(ctx);
        result
    }
}
