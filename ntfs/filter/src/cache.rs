//! Shared paged-pool cache. The push lock protects page ownership, LRU links,
//! counters and fill tickets. Never hold it across worker IPC or NTFS calls.
use super::*;
use core::ptr::copy_nonoverlapping;
use zd_wire::cache::{Directory, Fence, FileKey, Slot};

const TAG_POOL: u32 = u32::from_le_bytes(*b"ZdBC");
const PAGED: u64 = 0x100;
const INVALID: i32 = 0xc000000du32 as i32;
const RESOURCES: i32 = 0xc000009au32 as i32;
static mut LOCK: u64 = 0;
static mut STATE: State = State {
    table: Table::empty(),
    fence: Fence::new(),
    stats: unsafe { zeroed() },
};

struct Table {
    slots: *mut Slot,
    capacity: usize,
    dir: Directory,
}
impl Table {
    const fn empty() -> Self {
        Self {
            slots: null_mut(),
            capacity: 0,
            dir: Directory::empty(),
        }
    }
    fn new(mib: u32) -> Result<Self, i32> {
        if mib == 0 {
            return Ok(Self::empty());
        }
        if mib > MAX_CACHE_MIB {
            return Err(INVALID);
        }
        let capacity = mib as usize * (1024 * 1024 / BLOCK);
        // ExAllocatePool2 returns zeroed bytes. All-zero Slot = unused.
        let slots = unsafe {
            ExAllocatePool2(PAGED, (capacity * size_of::<Slot>()) as u64, TAG_POOL).cast::<Slot>()
        };
        if slots.is_null() {
            return Err(RESOURCES);
        }
        Ok(Self {
            slots,
            capacity,
            dir: Directory::empty(),
        })
    }
    fn parts(&mut self) -> (&mut Directory, &mut [Slot]) {
        let slots = if self.capacity == 0 {
            &mut [][..]
        } else {
            unsafe { core::slice::from_raw_parts_mut(self.slots, self.capacity) }
        };
        (&mut self.dir, slots)
    }
}
impl Drop for Table {
    fn drop(&mut self) {
        if self.slots.is_null() {
            return;
        }
        unsafe {
            for slot in self.parts().1 {
                if !slot.page.is_null() {
                    ExFreePoolWithTag(slot.page.cast(), TAG_POOL)
                }
            }
            ExFreePoolWithTag(self.slots.cast(), TAG_POOL);
        }
    }
}
struct State {
    table: Table,
    fence: Fence,
    stats: CacheStats,
}
fn locked<R>(f: impl FnOnce(&mut State) -> R) -> R {
    unsafe {
        KeEnterCriticalRegion();
        ExAcquirePushLockExclusiveEx(addr_of_mut!(LOCK), 0);
        let result = f(&mut *addr_of_mut!(STATE));
        ExReleasePushLockExclusiveEx(addr_of_mut!(LOCK), 0);
        KeLeaveCriticalRegion();
        result
    }
}
fn replace(next: Table) {
    let old = locked(|s| {
        s.fence.reset();
        s.stats.invalidations += s.stats.resident;
        s.stats.resident = 0;
        s.stats.limit = next.capacity as u64;
        core::mem::replace(&mut s.table, next)
    });
    drop(old);
}
pub fn shutdown() {
    replace(Table::empty())
}
pub unsafe extern "C" fn detached(_: PCFLT_RELATED_OBJECTS, _: u32) {
    clear();
}
fn clear() {
    // Detach the old page directory under the lock, then release the pages
    // outside it. Never reinstall an old capacity over a concurrent resize.
    let limit = locked(|s| s.table.capacity);
    let mib = (limit * BLOCK / 1048576) as u32;
    let mut next = Table::new(mib).unwrap_or_else(|_| Table::empty());
    locked(|s| {
        if s.table.capacity == limit {
            s.fence.reset();
            s.stats.invalidations += s.stats.resident;
            s.stats.resident = 0;
            s.stats.limit = next.capacity as u64;
            core::mem::swap(&mut s.table, &mut next);
        }
    });
}
// MessageNotify receives unlocked user pointers. Guard just the copy in a
// Windows x64 SEH scope, never retaining the pointers across the callback.
core::arch::global_asm!(
    r#"
.text
.p2align 4
.globl zd_guard_copy
.seh_proc zd_guard_copy
zd_guard_copy:
.seh_handler __C_specific_handler, @unwind, @except
sub rsp,40
.seh_stackalloc 40
.seh_endprologue
.Lzd_start:
call memmove
nop
.Lzd_end:
xor eax,eax
jmp .Lzd_ret
.Lzd_fault:
mov eax,0xc0000005
.Lzd_ret:
add rsp,40
ret
.seh_handlerdata
.long 1
.rva .Lzd_start,.Lzd_end
.long 1
.rva .Lzd_fault
.text
.seh_endproc
"#
);
unsafe extern "system" {
    fn zd_guard_copy(dst: PVOID, src: PVOID, len: usize) -> i32;
}
pub unsafe extern "C" fn message(
    _: PVOID,
    input: PVOID,
    n: u32,
    output: PVOID,
    cap: u32,
    used: *mut u32,
) -> i32 {
    unsafe {
        *used = 0;
        if input.is_null()
            || output.is_null()
            || n != 8
            || cap as usize != size_of::<CacheStats>()
            || KeGetCurrentIrql() != 0
        {
            return INVALID;
        }
        let mut args = [0u32; 2];
        let rc = zd_guard_copy(args.as_mut_ptr().cast(), input, 8);
        if rc != 0 {
            return rc;
        }
        match args[0] {
            CACHE_CONFIG => match Table::new(args[1]) {
                Ok(t) => replace(t),
                Err(e) => return e,
            },
            CACHE_QUERY => {}
            CACHE_CLEAR => clear(),
            _ => return INVALID,
        }
        let mut stats = locked(|s| s.stats);
        let rc = zd_guard_copy(output, addr_of_mut!(stats).cast(), cap as usize);
        if rc == 0 {
            *used = cap;
        }
        rc
    }
}

pub enum Probe {
    Bypass,
    Hit(usize),
    Miss { token: u64, bytes: usize },
}
// dst is a locked system mapping. The caller caps requests at MAX_IO.
pub unsafe fn probe(key: &FileKey, pos: u64, dst: *mut u8, n: usize) -> Probe {
    locked(|s| {
        if s.table.capacity == 0 || key.inode == 0 || WORKER.load(Ordering::Acquire) == 0 {
            s.stats.bypass += 1;
            return Probe::Bypass;
        }
        let block = pos / BLOCK as u64;
        let skip = pos as usize % BLOCK;
        let (dir, slots) = s.table.parts();
        if let Some(i) = dir.find(slots, key, block) {
            dir.touch(slots, i);
            let take = n.min(slots[i].len.saturating_sub(skip));
            unsafe { copy_nonoverlapping(slots[i].page.add(skip), dst, take) }
            s.stats.hits += 1;
            s.stats.hit_bytes += take as u64;
            return Probe::Hit(take);
        }
        // Coalesce consecutive misses without decoding a following hot block.
        let mut blocks = 1;
        while blocks < (skip + n).div_ceil(BLOCK).min(MAX_IO / BLOCK)
            && dir.find(slots, key, block + blocks as u64).is_none()
        {
            blocks += 1;
        }
        s.stats.misses += blocks as u64;
        Probe::Miss {
            token: s.fence.snapshot(),
            bytes: blocks * BLOCK,
        }
    })
}
pub fn fill(key: FileKey, start: u64, token: u64, bytes: &[u8]) {
    locked(|s| {
        if !s.fence.may_fill(token) || s.table.capacity == 0 {
            s.stats.rejected += 1;
            return;
        }
        let (dir, slots) = s.table.parts();
        for (k, chunk) in bytes.chunks(BLOCK).enumerate() {
            let block = start / BLOCK as u64 + k as u64;
            if dir.find(slots, &key, block).is_some() {
                continue;
            }
            // Allocate only when the first read actually needs a new page.
            let i = dir.insert(slots, key, block, chunk.len(), &mut s.stats);
            if slots[i].page.is_null() {
                slots[i].page = unsafe { ExAllocatePool2(PAGED, BLOCK as u64, TAG_POOL).cast() };
                if slots[i].page.is_null() {
                    dir.invalidate(
                        slots,
                        &key,
                        WRITE,
                        block * BLOCK as u64,
                        BLOCK,
                        &mut s.stats,
                    );
                    s.stats.rejected += 1;
                    continue;
                }
            }
            unsafe {
                copy_nonoverlapping(chunk.as_ptr(), slots[i].page, chunk.len());
            }
        }
    })
}
pub fn mutation<T>(key: &FileKey, op: u32, pos: u64, n: usize, work: impl FnOnce() -> T) -> T {
    // Invalidate before dispatch, including failed/partial writes. No fills
    // may commit during a mutation or from a read started before it.
    locked(|s| {
        s.fence.begin();
        let (dir, slots) = s.table.parts();
        dir.invalidate(slots, key, op, pos, n, &mut s.stats);
    });
    let result = work();
    locked(|s| s.fence.end());
    result
}
