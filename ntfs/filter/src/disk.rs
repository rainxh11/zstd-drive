//! Pool-backed fallible buffers and below-instance NTFS I/O.
use super::*;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};

pub type KResult<T> = Result<T, i32>;
pub const INVALID: i32 = 0xc000000du32 as i32;
pub const BAD: i32 = 0xc000003eu32 as i32;
pub const OOM: i32 = 0xc000009au32 as i32;
const POOL: u32 = u32::from_le_bytes(*b"ZdFs");
struct Allocator;
#[global_allocator]
static HEAP: Allocator = Allocator;
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > 16 {
            return null_mut();
        }
        unsafe { ExAllocatePool2(0x100, layout.size() as u64, POOL).cast() }
    }
    unsafe fn dealloc(&self, p: *mut u8, _: Layout) {
        unsafe { ExFreePoolWithTag(p.cast(), POOL) }
    }
}
pub fn reserve<T>(count: usize) -> KResult<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(count).map_err(|_| OOM)?;
    Ok(v)
}
pub fn bytes(n: usize) -> KResult<Vec<u8>> {
    let mut v = reserve(n)?;
    v.resize(n, 0);
    Ok(v)
}
pub fn check(rc: i32) -> KResult<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(if rc < 0 { rc } else { BAD })
    }
}
#[repr(C)]
#[derive(Default)]
pub struct Info {
    pub id: u64,
    pub size: u64,
    write: u64,
    access: u64,
    pub attr: u32,
    pub links: u32,
}
#[repr(C)]
pub struct File {
    instance: PFLT_INSTANCE,
    handle: HANDLE,
    file: PFILE_OBJECT,
}
unsafe extern "C" {
    fn zd_open(filter: PFLT_FILTER, p: *const u16, n: u32, mode: u32, out: *mut File) -> i32;
    fn zd_close(f: *const File);
    fn zd_info(f: *const File, out: *mut Info) -> i32;
    fn zd_stamp(f: *const File, i: *const Info) -> i32;
    fn zd_rw(f: *const File, write: u8, at: u64, buf: *mut u8, n: u32) -> i32;
    fn zd_dir(f: *const File, buf: *mut u8, n: u32, used: *mut u32) -> i32;
    fn zd_flush(f: *const File) -> i32;
    fn zd_discard(f: *const File) -> i32;
    pub fn zd_uuid(dst: *mut u8) -> i32;
    pub fn zd_ticks() -> u64;
    pub fn zd_stopping() -> u8;
    pub fn zd_parallel(f: unsafe extern "C" fn(PVOID), data: PVOID, stride: usize, n: u32);
}
impl Drop for File {
    fn drop(&mut self) {
        unsafe { zd_close(self) }
    }
}
impl File {
    pub fn open(path: &[u16], mode: u32) -> KResult<Self> {
        if path.len() > MAX_NAME || path.contains(&58) || path.contains(&0) {
            return Err(INVALID);
        }
        let mut ads;
        let name = if (2..=5).contains(&mode) {
            ads = reserve(path.len() + 16)?;
            ads.extend_from_slice(path);
            ads.extend(":ZstdDrive.030".encode_utf16());
            &ads[..]
        } else {
            path
        };
        let mut f = core::mem::MaybeUninit::uninit();
        unsafe {
            check(zd_open(
                FILTER,
                name.as_ptr(),
                name.len() as u32,
                mode,
                f.as_mut_ptr(),
            ))?;
            Ok(f.assume_init())
        }
    }
    pub fn info(&self) -> KResult<Info> {
        let mut i = Info::default();
        check(unsafe { zd_info(self, &mut i) })?;
        Ok(i)
    }
    pub fn stamp(&self, old: &Info) -> KResult<()> {
        check(unsafe { zd_stamp(self, old) })
    }
    pub fn flush(&self) -> KResult<()> {
        check(unsafe { zd_flush(self) })
    }
    pub fn discard(&self) -> KResult<()> {
        check(unsafe { zd_discard(self) })
    }
    pub fn read(&self, at: u64, b: &mut [u8]) -> KResult<()> {
        if b.is_empty() {
            return Ok(());
        }
        check(unsafe { zd_rw(self, 0, at, b.as_mut_ptr(), b.len() as u32) })
    }
    pub fn write(&self, at: u64, b: &[u8]) -> KResult<()> {
        if b.is_empty() {
            return Ok(());
        }
        cache::update(|s| s.file_write_bytes += b.len() as u64);
        check(unsafe { zd_rw(self, 1, at, b.as_ptr().cast_mut(), b.len() as u32) })
    }
    pub fn directory(&self, b: &mut [u8]) -> KResult<usize> {
        let mut used = 0;
        let rc = unsafe { zd_dir(self, b.as_mut_ptr(), b.len() as u32, &mut used) };
        if rc == 0x80000006u32 as i32 {
            return Ok(0);
        }
        check(rc)?;
        if used == 0 || used as usize > b.len() {
            return Err(BAD);
        }
        Ok(used as usize)
    }
    pub fn ctl(&self, code: u32, input: &[u8], output: &mut [u8]) -> KResult<usize> {
        let mut used = 0;
        check(unsafe {
            FltFsControlFile(
                self.instance,
                self.file,
                code,
                if input.is_empty() {
                    null_mut()
                } else {
                    input.as_ptr().cast_mut().cast()
                },
                input.len() as u32,
                if output.is_empty() {
                    null_mut()
                } else {
                    output.as_mut_ptr().cast()
                },
                output.len() as u32,
                &mut used,
            )
        })?;
        Ok(used as usize)
    }
}
pub fn eligible(attr: u32, size: u64) -> bool {
    attr & (1 | 4 | 16 | 0x200 | 0x400 | 0x800 | 0x1000 | 0x4000) == 0
        && (BLOCK as u64..=LIMIT).contains(&size)
}
