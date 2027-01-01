//! Driver-owned folder policy and discovery. Only the control/scanner thread
//! mutates the root list. Cleanup callbacks enqueue bounded, deduplicated names.
use super::*;
use alloc::vec::Vec;
use core::sync::atomic::AtomicBool;
use disk::{File, zd_ticks};
unsafe extern "C" {
    fn zd_prefix(a: *const u16, n: u32, b: *const u16) -> u8;
    fn zd_publish(p: *const Counters, n: u32);
    fn zd_now() -> u64;
}
pub struct Rule {
    pub path: Vec<u16>,
    pub include: bool,
    pub extensions: Vec<u16>,
}
impl Rule {
    fn contains(&self, name: &[u16]) -> bool {
        let n = self.path.len();
        name.get(n) == Some(&92)
            && unsafe { zd_prefix(self.path.as_ptr(), n as u32, name.as_ptr()) != 0 }
    }
    fn allows(&self, name: &[u16]) -> bool {
        if !self.contains(name) {
            return false;
        }
        let file = name.rsplit(|&c| c == 92).next().unwrap_or_default();
        let suffix = file
            .iter()
            .rposition(|&c| c == 46)
            .filter(|&i| i != 0)
            .map_or(&[][..], |i| &file[i + 1..]);
        let found = !suffix.is_empty()
            && self.extensions.split(|&c| c == 0).any(|ext| {
                ext.len() == suffix.len()
                    && unsafe { zd_prefix(ext.as_ptr(), ext.len() as u32, suffix.as_ptr()) != 0 }
            });
        self.include == found
    }
}
struct State {
    roots: Vec<Rule>,
    pending: retry::Queue,
    threads: usize,
    scan: bool,
}
static mut QUEUE: State = State {
    roots: Vec::new(),
    pending: retry::Queue::new(),
    threads: 1,
    scan: false,
};
static mut LOCK: u64 = 0;
static ACTIVE: AtomicBool = AtomicBool::new(false);
static CONNECTED: AtomicBool = AtomicBool::new(false);
fn locked<T>(f: impl FnOnce(&mut State) -> T) -> T {
    unsafe {
        KeEnterCriticalRegion();
        ExAcquirePushLockExclusiveEx(addr_of_mut!(LOCK), 0);
        let result = f(&mut *addr_of_mut!(QUEUE));
        ExReleasePushLockExclusiveEx(addr_of_mut!(LOCK), 0);
        KeLeaveCriticalRegion();
        result
    }
}
pub fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}
pub fn release() {
    ACTIVE.store(false, Ordering::Release);
    locked(|s| {
        s.roots = Vec::new();
        s.pending = retry::Queue::new();
        s.scan = false;
    });
}
pub fn error(rc: i32) {
    cache::update(|s| {
        s.errors += 1;
        s.last_status = rc as u32 as u64;
    })
}
pub fn hint(path: &[u16]) {
    if path.len() > MAX_NAME
        || path.contains(&58)
        || path.split(|&c| c == 92).any(|part| {
            part.iter()
                .copied()
                .take(20)
                .eq("ZstdDrive-benchmark-".encode_utf16())
        })
    {
        return;
    }
    let now = unsafe { zd_ticks() };
    let added = locked(|s| s.roots.iter().any(|r| r.allows(path)) && s.pending.hint(path, now));
    if added {
        cache::update(|s| s.hints += 1)
    }
}
pub fn configure(roots: Vec<Rule>, threads: usize, limit: u32, policy_id: u64) -> KResult<()> {
    cache::configure(limit)?;
    let n = roots.len();
    locked(|s| {
        s.scan = s.roots.len() != n
            || s.roots.iter().zip(&roots).any(|(a, b)| {
                a.path != b.path || a.include != b.include || a.extensions != b.extensions
            });
        if s.scan {
            s.pending
                .retain(|path| roots.iter().any(|r| r.allows(path)));
        }
        s.roots = roots;
        s.threads = threads;
    });
    ACTIVE.store(n > 0, Ordering::Release);
    CONNECTED.store(true, Ordering::Release);
    cache::update(|s| {
        s.active = n as u64;
        s.policy_id = policy_id;
    });
    Ok(())
}
pub fn disconnect() -> KResult<()> {
    if active() {
        return Err(INVALID);
    }
    CONNECTED.store(false, Ordering::Release);
    cache::shutdown();
    Ok(())
}
pub fn request_scan() {
    locked(|s| s.scan = true)
}
enum Work {
    Background(u8),
    Restore,
    Fixture,
}
fn process(path: &[u16], work: Work, threads: usize) -> KResult<u64> {
    let start = unsafe { zd_ticks() };
    let (size, stored) = match work {
        Work::Restore => match index::restore(path)? {
            Some(pair) => pair,
            None => return Ok(0),
        },
        Work::Background(_) | Work::Fixture => {
            if matches!(work, Work::Background(1..)) {
                cache::update(|s| s.retry_attempts += 1);
            }
            match index::prepare(path, threads) {
                Ok(Some(candidate)) => candidate.commit()?,
                Ok(None) => return Ok(0),
                Err(rc)
                    if let Work::Background(failures) = work
                        && retry::busy(rc) =>
                {
                    let now = unsafe { zd_ticks() };
                    if !locked(|s| s.pending.defer(path, failures, now)) {
                        cache::update(|s| s.retry_dropped += 1);
                    }
                    return Ok(0);
                }
                Err(rc) if matches!(work, Work::Background(_)) && retry::gone(rc) => return Ok(0),
                Err(rc) => return Err(rc),
            }
        }
    };
    let elapsed = unsafe { zd_ticks() }.saturating_sub(start);
    cache::update(|s| {
        if matches!(work, Work::Restore) {
            s.recalled += 1;
            s.output += size;
            s.read_ticks += elapsed;
        } else {
            s.packed += 1;
            s.input += size;
            s.stored += stored;
            s.pack_ticks += elapsed;
        }
    });
    Ok(stored)
}
pub fn fixture(path: &[u16], threads: usize) -> KResult<u64> {
    if !locked(|s| s.roots.iter().any(|r| r.contains(path))) {
        return Err(INVALID);
    }
    process(path, Work::Fixture, threads)
}
fn u32at(b: &[u8], at: usize) -> u32 {
    let mut n = [0; 4];
    n.copy_from_slice(&b[at..at + 4]);
    u32::from_le_bytes(n)
}
struct Directory {
    file: File,
    buf: Vec<u8>,
    used: usize,
    next: usize,
    depth: usize,
}
impl Directory {
    fn open(path: &[u16]) -> KResult<Self> {
        let file = File::open(path, 1)?;
        if file.info()?.attr & 0x400 != 0 {
            return Err(INVALID);
        }
        Ok(Self {
            file,
            buf: bytes(16384)?,
            used: 0,
            next: 0,
            depth: path.len(),
        })
    }
    fn advance(&mut self, path: &mut Vec<u16>) -> KResult<Option<(u32, u64)>> {
        // FILE_DIRECTORY_INFORMATION, fixed prefix followed by counted UTF-16.
        if self.next == self.used {
            self.used = self.file.directory(&mut self.buf)?;
            self.next = 0;
            if self.used == 0 {
                return Ok(None);
            }
        }
        let e = &self.buf[self.next..self.used];
        if e.len() < 64 {
            return Err(BAD);
        }
        let next = u32at(e, 0) as usize;
        let n = u32at(e, 60) as usize;
        if n == 0
            || n % 2 != 0
            || n > e.len() - 64
            || (next != 0 && (next < 64 + n || next > e.len()))
        {
            return Err(BAD);
        }
        self.next += if next == 0 { e.len() } else { next };
        let attr = u32at(e, 56);
        let size = u32at(e, 40) as u64 | ((u32at(e, 44) as u64) << 32);
        path.truncate(self.depth);
        if path.len() + 1 + n / 2 > MAX_NAME {
            return Err(INVALID);
        }
        path.push(92);
        for ch in e[64..64 + n].chunks_exact(2) {
            let c = u16::from_le_bytes([ch[0], ch[1]]);
            if matches!(c, 0 | 47 | 58 | 92) {
                return Err(INVALID);
            }
            path.push(c);
        }
        Ok(Some((attr, size)))
    }
}
fn scan(root: &Rule, restore: bool, threads: usize) -> KResult<()> {
    let mut path = reserve(MAX_NAME)?;
    path.extend_from_slice(&root.path);
    let mut stack = reserve(256)?;
    stack.push(Directory::open(&path)?);
    let mut failed = None;
    while let Some(dir) = stack.last_mut() {
        if unsafe { disk::zd_stopping() } != 0 {
            return Err(INVALID);
        }
        let Some((attr, size)) = dir.advance(&mut path)? else {
            stack.pop();
            continue;
        };
        let name = &path[dir.depth + 1..];
        if name == [46] || name == [46, 46] {
            continue;
        }
        if attr & 16 != 0 {
            if attr & 0x400 != 0 {
                continue;
            }
            if stack.len() >= 256 {
                return Err(INVALID);
            }
            match Directory::open(&path) {
                Ok(d) => stack.push(d),
                Err(e) => {
                    error(e);
                    failed = Some(e)
                }
            }
            continue;
        }
        if if restore {
            attr & 0x400 == 0
        } else {
            !disk::eligible(attr, size) || !root.allows(&path)
        } {
            continue;
        }
        // Explicit scans may retry early. Carry forward the exponent, and
        // leave no stale deadline after a successful scan.
        let work = if restore {
            Work::Restore
        } else {
            let failures = locked(|s| s.pending.take(&path)).map_or(0, |p| p.failures);
            Work::Background(failures)
        };
        if let Err(e) = process(&path, work, threads) {
            error(e);
            failed = Some(e)
        }
    }
    if restore && let Some(e) = failed {
        return Err(e);
    }
    Ok(())
}
// Only this lane changes roots. Make a fallible snapshot so no locks span NTFS.
fn rule(i: usize) -> KResult<Rule> {
    locked(|s| {
        let r = s.roots.get(i).ok_or(INVALID)?;
        let mut path = reserve(r.path.len())?;
        path.extend_from_slice(&r.path);
        let mut extensions = reserve(r.extensions.len())?;
        extensions.extend_from_slice(&r.extensions);
        Ok(Rule {
            path,
            extensions,
            include: r.include,
        })
    })
}
pub fn restore(path: &[u16]) -> KResult<()> {
    let i = locked(|s| s.roots.iter().position(|r| r.path == path)).ok_or(INVALID)?;
    cache::update(|s| s.task = RESTORE as u64);
    let result = rule(i).and_then(|r| scan(&r, true, 1));
    cache::update(|s| s.task = 0);
    result?;
    cache::clear();
    let n = locked(|s| {
        let removed = s.roots.remove(i);
        s.pending.retain(|path| !removed.contains(path));
        s.roots.len()
    });
    ACTIVE.store(n > 0, Ordering::Release);
    cache::update(|s| s.active = n as u64);
    Ok(())
}
#[unsafe(no_mangle)]
pub extern "C" fn zd_background() {
    let (threads, n) = locked(|s| {
        (
            s.threads,
            if core::mem::take(&mut s.scan) {
                s.roots.len()
            } else {
                0
            },
        )
    });
    if n > 0 {
        cache::update(|s| s.task = SCAN as u64);
        for i in 0..n {
            if let Err(e) = rule(i).and_then(|r| scan(&r, false, threads)) {
                error(e)
            }
            if unsafe { disk::zd_stopping() } != 0 {
                break;
            }
        }
        cache::update(|s| {
            s.task = 0;
            s.scans_finished += 1;
        });
    }
    for _ in 0..16 {
        let now = unsafe { zd_ticks() };
        let next = locked(|s| s.pending.ready(now));
        let Some(p) = next else { break };
        if locked(|s| s.roots.iter().any(|r| r.allows(&p.path)))
            && let Err(e) = process(&p.path, Work::Background(p.failures), threads)
        {
            error(e)
        }
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn zd_snapshot() {
    let mut s = cache::snapshot();
    s.deferred = locked(|q| q.pending.deferred()) as u64;
    if CONNECTED.load(Ordering::Acquire) {
        s.heartbeat = unsafe { zd_now() }
    }
    unsafe { zd_publish(&s, size_of::<Counters>() as u32) }
}
