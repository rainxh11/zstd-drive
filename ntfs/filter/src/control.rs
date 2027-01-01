//! Administrator-only, bounded control packets. No user pointers survive a call.
use super::*;
use alloc::vec::Vec;
use jobs::Rule;
unsafe extern "C" {
    fn zd_subject() -> PVOID;
    fn zd_release_subject(token: PVOID);
    fn zd_section(token: PVOID, stage: *mut u32) -> i32;
    fn zd_enter() -> u8;
    fn zd_leave();
    fn zd_shutdown();
    fn zd_submit(job: PVOID);
}
pub fn shutdown() {
    unsafe { zd_shutdown() }
}
struct Cursor<'a>(&'a [u8]);
impl Cursor<'_> {
    fn number(&mut self) -> KResult<u32> {
        let (n, tail) = self.0.split_at_checked(4).ok_or(INVALID)?;
        self.0 = tail;
        Ok(u32::from_le_bytes([n[0], n[1], n[2], n[3]]))
    }
    fn string(&mut self) -> KResult<Vec<u16>> {
        let n = self.number()? as usize;
        if n > MAX_NAME {
            return Err(INVALID);
        }
        let (s, tail) = self.0.split_at_checked(n * 2).ok_or(INVALID)?;
        self.0 = tail;
        let mut out = reserve(n)?;
        out.extend(s.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])));
        Ok(out)
    }
    fn path(&mut self) -> KResult<Vec<u16>> {
        let p = self.string()?;
        let prefix = r"\Device\HarddiskVolume";
        if !p
            .iter()
            .copied()
            .take(prefix.len())
            .eq(prefix.encode_utf16())
            || p.iter().any(|c| matches!(c, 0 | 47 | 58))
        {
            return Err(INVALID);
        }
        let mut components = p[prefix.len()..].split(|&c| c == 92);
        let volume = components.next().ok_or(INVALID)?;
        if volume.is_empty()
            || !volume.iter().all(|&c| (48..=57).contains(&c))
            || !p[prefix.len()..].contains(&92)
            || components.any(|c| c.is_empty() || c == [46] || c == [46, 46])
        {
            return Err(INVALID);
        }
        Ok(p)
    }
    fn end(&self) -> KResult<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(INVALID)
        }
    }
    fn run(&mut self) -> KResult<u64> {
        match self.number()? {
            CONFIGURE => {
                let threads = self.number()? as usize;
                let mib = self.number()?;
                let count = self.number()? as usize;
                let id = self.number()? as u64 | ((self.number()? as u64) << 32);
                if !(1..=32).contains(&threads) || mib > MAX_CACHE_MIB || count > 512 {
                    return Err(INVALID);
                }
                let mut roots = reserve(count)?;
                for _ in 0..count {
                    let path = self.path()?;
                    let include = self.number()?;
                    if include > 1 {
                        return Err(INVALID);
                    }
                    let extensions = self.string()?;
                    roots.push(Rule {
                        path,
                        include: include == 1,
                        extensions,
                    });
                }
                self.end()?;
                jobs::configure(roots, threads, mib, id)?;
            }
            SCAN => {
                self.end()?;
                jobs::request_scan()
            }
            RESTORE => {
                let path = self.path()?;
                self.end()?;
                jobs::restore(&path)?
            }
            PACK_FIXTURE => {
                let n = self.number()? as usize;
                let path = self.path()?;
                self.end()?;
                if !(1..=32).contains(&n) {
                    return Err(INVALID);
                }
                return jobs::fixture(&path, n);
            }
            DISABLE => {
                self.end()?;
                jobs::disconnect()?
            }
            _ => return Err(INVALID),
        }
        Ok(0)
    }
}
struct Command<'a> {
    data: &'a [u8],
    result: KResult<u64>,
    subject: PVOID,
    stage: u32,
}
#[unsafe(no_mangle)]
unsafe extern "C" fn zd_command(arg: PVOID) {
    let job = unsafe { &mut *arg.cast::<Command>() };
    if !job.subject.is_null() {
        let rc = unsafe { zd_section(job.subject, &mut job.stage) };
        if rc < 0 {
            job.result = Err(rc);
            return;
        }
    }
    job.stage = 6;
    job.result = Cursor(job.data).run();
    jobs::zd_snapshot();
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
            || !(4..=MAX_CONFIG).contains(&(n as usize))
            || cap != 8
            || KeGetCurrentIrql() != 0
            || zd_enter() == 0
        {
            return INVALID;
        }
        let result = (|| {
            let mut data = bytes(n as usize)?;
            disk::check(cache::zd_guard_copy(
                data.as_mut_ptr().cast(),
                input,
                data.len(),
            ))?;
            let subject = if data[..4] == CONFIGURE.to_le_bytes() {
                zd_subject()
            } else {
                null_mut()
            };
            let mut job = Command {
                data: &data,
                result: Err(BAD),
                subject,
                stage: 0,
            };
            zd_submit(addr_of_mut!(job).cast());
            if !subject.is_null() {
                zd_release_subject(subject);
            }
            let mut value = job
                .result
                .unwrap_or_else(|rc| (1u64 << 63) | ((job.stage as u64) << 32) | rc as u32 as u64);
            disk::check(cache::zd_guard_copy(output, addr_of_mut!(value).cast(), 8))?;
            *used = 8;
            Ok(())
        })();
        zd_leave();
        result.err().unwrap_or(0)
    }
}
