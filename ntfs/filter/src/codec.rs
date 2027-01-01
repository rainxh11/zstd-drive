//! Synchronous, independent Zstd frames. Only kernel-owned buffers enter C.
use super::*;
use core::sync::atomic::AtomicPtr;

const TAG_POOL: u32 = u32::from_le_bytes(*b"ZdZs");
const INVALID: i32 = 0xc000000du32 as i32;
const RESOURCES: i32 = 0xc000009au32 as i32;
const CORRUPT: i32 = 0xc000003eu32 as i32;
const BOUND: usize = BLOCK + 1024;
const LEVEL: i32 = 3;
// Up to 32 parallel submissions plus the four foreground I/O lanes.
static FREE: [AtomicPtr<u8>; 36] = [const { AtomicPtr::new(null_mut()) }; 36];
static BUSY: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" {
    fn KeExpandKernelStackAndCalloutEx(
        f: unsafe extern "system" fn(PVOID),
        arg: PVOID,
        bytes: usize,
        wait: u8,
        context: PVOID,
    ) -> i32;
    fn ZSTD_estimateCCtxSize(level: i32) -> usize;
    fn ZSTD_estimateDCtxSize() -> usize;
    fn ZSTD_initStaticCCtx(mem: PVOID, n: usize) -> PVOID;
    fn ZSTD_initStaticDCtx(mem: PVOID, n: usize) -> PVOID;
    fn ZSTD_compressCCtx(
        ctx: PVOID,
        dst: PVOID,
        cap: usize,
        src: PVOID,
        n: usize,
        level: i32,
    ) -> usize;
    fn ZSTD_decompressDCtx(ctx: PVOID, dst: PVOID, cap: usize, src: PVOID, n: usize) -> usize;
}

struct Scratch(*mut u8);
impl Drop for Scratch {
    fn drop(&mut self) {
        if !self.0.is_null()
            && !FREE.iter().any(|slot| {
                slot.compare_exchange(null_mut(), self.0, Ordering::Release, Ordering::Relaxed)
                    .is_ok()
            })
        {
            unsafe { ExFreePoolWithTag(self.0.cast(), TAG_POOL) }
        }
        BUSY.fetch_sub(1, Ordering::Release);
    }
}
pub fn drain() {
    for slot in &FREE {
        let p = slot.swap(null_mut(), Ordering::Acquire);
        if !p.is_null() {
            unsafe { ExFreePoolWithTag(p.cast(), TAG_POOL) }
        }
    }
}
struct Job {
    encode: bool,
    input: PVOID,
    len: usize,
    output: PVOID,
    workspace: PVOID,
    size: usize,
    result: usize,
}
unsafe extern "system" fn run(arg: PVOID) {
    unsafe {
        let j = &mut *arg.cast::<Job>();
        if j.encode {
            let ctx = ZSTD_initStaticCCtx(j.workspace, j.size);
            if !ctx.is_null() {
                j.result = ZSTD_compressCCtx(ctx, j.output, BOUND, j.input, j.len, LEVEL);
            }
        } else {
            let ctx = ZSTD_initStaticDCtx(j.workspace, j.size);
            if !ctx.is_null() {
                j.result = ZSTD_decompressDCtx(ctx, j.output, BLOCK, j.input, j.len);
            }
        }
    }
}
unsafe fn transform(op: u32, input: PVOID, n: usize, output: PVOID, used: *mut u32) -> i32 {
    let encode = op == 1;
    if (encode && n != BLOCK) || (!encode && !(1..BLOCK).contains(&n)) {
        return INVALID;
    }
    unsafe {
        let size = ZSTD_estimateCCtxSize(LEVEL).max(ZSTD_estimateDCtxSize());
        if size == 0 || size > 4 * 1024 * 1024 {
            return RESOURCES;
        }
        if BUSY.fetch_add(1, Ordering::Acquire) >= FREE.len() {
            BUSY.fetch_sub(1, Ordering::Release);
            return RESOURCES;
        }
        let scratch = Scratch(
            FREE.iter()
                .map(|s| s.swap(null_mut(), Ordering::Acquire))
                .find(|p| !p.is_null())
                .unwrap_or_else(|| {
                    ExAllocatePool2(0x100, (BLOCK + BOUND + size) as u64, TAG_POOL).cast()
                }),
        );
        let p = scratch.0;
        if p.is_null() {
            return RESOURCES;
        }
        core::ptr::copy_nonoverlapping(input.cast::<u8>(), p, n);
        let mut job = Job {
            encode,
            input: p.cast(),
            len: n,
            output: p.add(BLOCK).cast(),
            workspace: p.add(BLOCK + BOUND).cast(),
            size,
            result: 0,
        };
        let status = KeExpandKernelStackAndCalloutEx(
            run,
            addr_of_mut!(job).cast(),
            48 * 1024,
            1,
            null_mut(),
        );
        if status != 0 {
            return status;
        }
        // Errors are returned as large unsigned sizes. Never copy a failed frame.
        if job.result == 0 || job.result > BOUND || (!encode && job.result != BLOCK) {
            return CORRUPT;
        }
        let (src, len) = if encode && job.result >= BLOCK {
            (job.input, BLOCK)
        } else {
            (job.output, job.result)
        };
        core::ptr::copy_nonoverlapping(src.cast::<u8>(), output.cast(), len);
        *used = len as u32;
        0
    }
}
pub fn block(encode: bool, src: &[u8], dst: &mut [u8]) -> KResult<usize> {
    if dst.len() != BLOCK {
        return Err(INVALID);
    }
    let mut n = 0;
    disk::check(unsafe {
        transform(
            encode as u32,
            src.as_ptr().cast_mut().cast(),
            src.len(),
            dst.as_mut_ptr().cast(),
            &mut n,
        )
    })?;
    Ok(n as usize)
}
