//! ZDBLOCK1. The currently published header and its extents remain untouched
//! until the replacement table and data are durable.
use super::*;
use alloc::vec::Vec;
use disk::{File, check};
const START: u64 = 8192;
const ENTRY: usize = 48;
type Digest = [u8; 32];
fn hash(b: &[u8]) -> Digest {
    *blake3::hash(b).as_bytes()
}
fn get(b: &[u8], off: usize) -> u64 {
    let mut v = [0; 8];
    v.copy_from_slice(&b[off..off + 8]);
    u64::from_le_bytes(v)
}
fn put(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes())
}
fn count(size: u64) -> usize {
    size.div_ceil(BLOCK as u64) as usize
}
pub struct Index {
    pub size: u64,
    id: Digest,
    generation: u64,
    table: u64,
    inactive: Option<(u64, usize)>,
    entries: Vec<u8>,
}
impl Index {
    pub fn load(f: &File, id: Digest) -> KResult<Self> {
        let mut headers = bytes(START as usize)?;
        f.read(0, &mut headers)?;
        let h = headers
            .chunks_exact(4096)
            .filter(|h| h[..8] == INDEX_MAGIC && h[8..40] == id && hash(&h[..96]) == h[96..128])
            .max_by_key(|h| get(h, 40))
            .ok_or(BAD)?;
        let generation = get(h, 40);
        let size = get(h, 48);
        let table = get(h, 56);
        let end = f.info()?.size;
        if size > LIMIT
            || table < START
            || table > end
            || (count(size) * ENTRY) as u64 > end - table
        {
            return Err(BAD);
        }
        let mut entries = bytes(count(size) * ENTRY)?;
        f.read(table, &mut entries)?;
        if hash(&entries) != h[64..96] {
            return Err(BAD);
        }
        for e in entries.chunks_exact(ENTRY) {
            let at = get(e, 0);
            let n = get(e, 8);
            if n == 0 {
                if e.iter().any(|&b| b != 0) {
                    return Err(BAD);
                }
            } else if at < START || at > end || n > BLOCK as u64 || n > end - at {
                return Err(BAD);
            }
        }
        // The alternate header only suggests a location. Its contents are
        // never trusted as the source of the new index.
        let other = &headers[if generation % 2 == 0 { 4096 } else { 0 }..];
        let previous = get(other, 56);
        let previous_size = get(other, 48);
        let inactive = if other[..8] == INDEX_MAGIC
            && other[8..40] == id
            && hash(&other[..96]) == other[96..128]
            && get(other, 40) < generation
            && previous_size <= LIMIT
            && previous >= START
            && previous <= end
            && (count(previous_size) * ENTRY) as u64 <= end - previous
        {
            Some((previous, count(previous_size) * ENTRY))
        } else {
            None
        };
        let idx = Self {
            size,
            id,
            generation,
            table,
            inactive,
            entries,
        };
        if idx.ranges()?.windows(2).any(|p| p[0].1 > p[1].0) {
            return Err(BAD);
        }
        Ok(idx)
    }
    fn ranges(&self) -> KResult<Vec<(u64, u64)>> {
        let mut ranges = reserve(count(self.size) + 2)?;
        if !self.entries.is_empty() {
            ranges.push((self.table, self.table + self.entries.len() as u64))
        }
        for e in self.entries.chunks_exact(ENTRY) {
            let n = get(e, 8);
            if n > 0 {
                let a = get(e, 0);
                ranges.push((a, a + n))
            }
        }
        ranges.sort_unstable();
        Ok(ranges)
    }
    fn publish(&self, f: &File, at: u64, reuse: bool) -> KResult<()> {
        let gen_next = self.generation.checked_add(1).ok_or(BAD)?;
        if reuse {
            let mut old = bytes(self.entries.len())?;
            f.read(at, &mut old)?;
            let mut run = None;
            for (i, (a, b)) in old.chunks(4096).zip(self.entries.chunks(4096)).enumerate() {
                if a != b {
                    run.get_or_insert(i * 4096);
                } else if let Some(start) = run.take() {
                    f.write(at + start as u64, &self.entries[start..i * 4096])?;
                }
            }
            if let Some(start) = run {
                f.write(at + start as u64, &self.entries[start..])?
            }
        } else {
            f.write(at, &self.entries)?;
        }
        f.flush()?;
        let mut h = bytes(4096)?;
        h[..8].copy_from_slice(&INDEX_MAGIC);
        h[8..40].copy_from_slice(&self.id);
        put(&mut h, 40, gen_next);
        put(&mut h, 48, self.size);
        put(&mut h, 56, at);
        h[64..96].copy_from_slice(&hash(&self.entries));
        let seal = hash(&h[..96]);
        h[96..128].copy_from_slice(&seal);
        f.write((gen_next % 2) * 4096, &h)?;
        f.flush()
    }
    fn block(&self, f: &File, i: usize, raw: &mut [u8], frame: &mut [u8]) -> KResult<()> {
        let Some(e) = self.entries.get(i * ENTRY..i * ENTRY + ENTRY) else {
            raw.fill(0);
            return Ok(());
        };
        let len = get(e, 8) as usize;
        if len == 0 {
            raw.fill(0);
            return Ok(());
        }
        let at = get(e, 0);
        if len == BLOCK {
            f.read(at, raw)?
        } else {
            f.read(at, &mut frame[..len])?;
            codec::block(false, &frame[..len], raw)?;
        }
        if hash(raw) != e[16..48] {
            return Err(BAD);
        }
        Ok(())
    }
    pub fn read(&self, f: &File, offset: u64, out: &mut [u8]) -> KResult<usize> {
        let n = out.len().min(self.size.saturating_sub(offset) as usize);
        let mut done = 0;
        let mut raw = bytes(BLOCK)?;
        let mut frame = bytes(BLOCK)?;
        while done < n {
            let pos = offset as usize + done;
            let within = pos % BLOCK;
            let take = (n - done).min(BLOCK - within);
            self.block(f, pos / BLOCK, &mut raw, &mut frame)?;
            out[done..done + take].copy_from_slice(&raw[within..within + take]);
            done += take;
        }
        Ok(n)
    }
    pub fn change(mut self, f: &File, offset: u64, patch: Option<&[u8]>) -> KResult<u64> {
        let pos = if offset == APPEND && patch.is_some() {
            self.size
        } else {
            offset
        };
        let size = if let Some(p) = patch {
            self.size
                .max(pos.checked_add(p.len() as u64).ok_or(INVALID)?)
        } else {
            pos
        };
        if size > LIMIT {
            return Err(INVALID);
        }
        let mut used = self.ranges()?;
        // Reserve the inactive table before allocating replacement frames.
        // Even a forged or interrupted old generation cannot alias active data.
        let needed = count(size) * ENTRY;
        let reuse = self.inactive.filter(|&(at, len)| {
            needed > 0
                && needed <= len
                && used
                    .iter()
                    .all(|&(lo, hi)| hi <= at || at + (needed as u64) <= lo)
        });
        if let Some((at, _)) = reuse {
            used.push((at, at + needed as u64));
            used.sort_unstable();
        }
        let mut ranges = used.iter().peekable();
        let mut cursor = START;
        let mut allocate = |len: u64| {
            while let Some(r) = ranges.peek() {
                if cursor + len <= r.0 {
                    break;
                }
                cursor = cursor.max(r.1);
                ranges.next();
            }
            let at = cursor;
            cursor += len;
            at
        };
        let mut dirty = self.size != size;
        let bytes_needed = count(size) * ENTRY;
        self.entries
            .try_reserve_exact(bytes_needed.saturating_sub(self.entries.len()))
            .map_err(|_| OOM)?;
        self.entries.resize(bytes_needed, 0);
        let start = pos as usize;
        let end = match patch {
            Some(p) => start + p.len(),
            None if size < self.size => start.next_multiple_of(BLOCK),
            None => start,
        };
        let mut p = start;
        let mut raw = bytes(BLOCK)?;
        let mut frame = bytes(BLOCK)?;
        while p < end {
            let i = p / BLOCK;
            let within = p % BLOCK;
            let take = (BLOCK - within).min(end - p);
            if take < BLOCK {
                self.block(f, i, &mut raw, &mut frame)?
            }
            if let Some(b) = patch {
                raw[within..within + take].copy_from_slice(&b[p - start..p - start + take])
            } else {
                raw[within..].fill(0)
            }
            let e = &mut self.entries[i * ENTRY..(i + 1) * ENTRY];
            let digest = hash(&raw);
            if digest != e[16..48] {
                if raw.iter().all(|&x| x == 0) {
                    dirty |= get(e, 8) != 0;
                    e.fill(0);
                } else {
                    let len = codec::block(true, &raw, &mut frame)?;
                    let at = allocate(len as u64);
                    f.write(at, &frame[..len])?;
                    put(e, 0, at);
                    put(e, 8, len as u64);
                    e[16..].copy_from_slice(&digest);
                    dirty = true;
                }
            }
            p += take;
        }
        self.size = size;
        if dirty {
            let table = reuse.map_or_else(|| allocate(self.entries.len() as u64), |v| v.0);
            self.publish(f, table, reuse.is_some())?
        }
        Ok(size)
    }
    // Decompress and compare each block with the original before deallocation.
    // Restore also reads back before the recovery tag can be removed.
    fn verify(&self, src: &File, ads: &File, restore: bool) -> KResult<()> {
        let mut raw = bytes(BLOCK)?;
        let mut temp = bytes(BLOCK)?;
        for i in 0..count(self.size) {
            let at = (i * BLOCK) as u64;
            let n = BLOCK.min((self.size - at) as usize);
            self.block(ads, i, &mut raw, &mut temp)?;
            if restore {
                src.write(at, &raw[..n])?
            }
            src.read(at, &mut temp[..n])?;
            if raw[..n] != temp[..n] {
                return Err(BAD);
            }
        }
        if src.info()?.size != self.size {
            return Err(BAD);
        }
        Ok(())
    }
}
struct Frame {
    raw: Vec<u8>,
    frame: Vec<u8>,
    result: KResult<usize>,
    digest: Digest,
}
unsafe extern "C" fn compress(ptr: PVOID) {
    let t = unsafe { &mut *ptr.cast::<Frame>() };
    t.digest = hash(&t.raw);
    t.result = codec::block(true, &t.raw, &mut t.frame);
}
struct Plan {
    idx: Index,
    frames: Vec<Frame>,
    prefix: Vec<u8>,
}
impl Plan {
    fn measure(src: &File, size: u64, threads: usize) -> KResult<Option<Self>> {
        let mut idx = Index {
            size,
            id: [0; 32],
            generation: 0,
            table: START,
            inactive: None,
            entries: bytes(count(size) * ENTRY)?,
        };
        let lanes = threads.clamp(1, 32).min(count(size));
        let mut frames = reserve(lanes)?;
        for _ in 0..lanes {
            frames.push(Frame {
                raw: bytes(BLOCK)?,
                frame: bytes(BLOCK)?,
                result: Err(BAD),
                digest: [0; 32],
            })
        }
        let mut prefix = reserve((size as usize).min(4 * 1024 * 1024))?;
        let mut i = 0;
        while i < count(size) {
            if unsafe { disk::zd_stopping() } != 0 {
                return Err(INVALID);
            }
            let n = lanes.min(count(size) - i);
            for (k, t) in frames[..n].iter_mut().enumerate() {
                let at = ((i + k) * BLOCK) as u64;
                let take = BLOCK.min((size - at) as usize);
                src.read(at, &mut t.raw[..take])?;
                t.raw[take..].fill(0);
            }
            unsafe {
                disk::zd_parallel(
                    compress,
                    frames.as_mut_ptr().cast(),
                    size_of::<Frame>(),
                    n as u32,
                )
            }
            for t in &frames[..n] {
                let len = t.result?;
                if idx.table + len as u64 + idx.entries.len() as u64 + 8192 >= size {
                    return Ok(None);
                }
                if idx.table - START + len as u64 <= prefix.capacity() as u64 {
                    prefix.extend_from_slice(&t.frame[..len]);
                }
                let e = &mut idx.entries[i * ENTRY..(i + 1) * ENTRY];
                put(e, 0, idx.table);
                put(e, 8, len as u64);
                e[16..].copy_from_slice(&t.digest);
                idx.table += len as u64;
                i += 1;
            }
        }
        check(unsafe { disk::zd_uuid(idx.id.as_mut_ptr()) })?;
        Ok(Some(Self {
            idx,
            frames,
            prefix,
        }))
    }
    fn commit(&mut self, src: &File, ads: &File) -> KResult<()> {
        ads.write(START, &self.prefix)?;
        let first = self
            .idx
            .entries
            .chunks_exact(ENTRY)
            .take_while(|e| get(e, 0) < START + self.prefix.len() as u64)
            .count();
        let mut i = first;
        while i < count(self.idx.size) {
            let n = self.frames.len().min(count(self.idx.size) - i);
            for (k, t) in self.frames[..n].iter_mut().enumerate() {
                let at = ((i + k) * BLOCK) as u64;
                let take = BLOCK.min((self.idx.size - at) as usize);
                src.read(at, &mut t.raw[..take])?;
                t.raw[take..].fill(0);
            }
            unsafe {
                disk::zd_parallel(
                    compress,
                    self.frames.as_mut_ptr().cast(),
                    size_of::<Frame>(),
                    n as u32,
                )
            }
            for t in &self.frames[..n] {
                let e = &self.idx.entries[i * ENTRY..(i + 1) * ENTRY];
                let len = t.result?;
                if len != get(e, 8) as usize || t.digest != e[16..] {
                    return Err(BAD);
                }
                ads.write(get(e, 0), &t.frame[..len])?;
                i += 1;
            }
        }
        self.idx.publish(ads, self.idx.table, false)?;
        Index::load(ads, self.idx.id)?.verify(src, ads, false)
    }
}

fn tag_header() -> [u8; 24 + PAYLOAD_BYTES] {
    let mut tag = [0u8; 24 + PAYLOAD_BYTES];
    tag[..4].copy_from_slice(&TAG.to_le_bytes());
    tag[8..24].copy_from_slice(&GUID);
    tag
}

pub fn restore(path: &[u16]) -> KResult<Option<(u64, u64)>> {
    let src = File::open(path, 0)?;
    let info = src.info()?;
    if info.links != 1 {
        return Err(INVALID);
    }
    let tag = tag_header();
    if info.attr & 0x400 == 0 {
        return Ok(None);
    }
    let mut data = bytes(16384)?;
    let n = src.ctl(0x900a8, &[], &mut data)?;
    if n < 24 || data[..4] != tag[..4] || data[8..24] != GUID {
        return Ok(None);
    }
    if n != tag.len() || data[24..32] != INDEX_MAGIC {
        return Err(BAD);
    }
    let mut id = [0; 32];
    id.copy_from_slice(&data[48..80]);
    let ads = File::open(path, 5)?;
    let a = ads.info()?;
    if a.id != info.id {
        return Err(BAD);
    }
    let idx = Index::load(&ads, id)?;
    if idx.size != info.size {
        return Err(BAD);
    }
    idx.verify(&src, &ads, true)?;
    src.flush()?;
    if info.attr & 0x200 != 0 {
        src.ctl(0x900c4, &[0], &mut [])?;
    }
    src.ctl(0x900ac, &tag[..24], &mut [])?;
    src.flush()?;
    ads.discard()?;
    drop(ads);
    src.stamp(&info)?;
    Ok(Some((info.size, a.size)))
}

// Only acquisition and measurement errors may be deferred. Once a new
// stream exists the caller must see every verification or commit failure.
pub struct Candidate {
    src: File,
    info: disk::Info,
    plan: Plan,
    ads: File,
}
pub fn prepare(path: &[u16], threads: usize) -> KResult<Option<Candidate>> {
    let meta = File::open(path, 6)?.info()?;
    if !disk::eligible(meta.attr, meta.size) || meta.links != 1 {
        return Ok(None);
    }
    let src = File::open(path, 0)?;
    let info = src.info()?;
    if !disk::eligible(info.attr, info.size) || info.links != 1 {
        return Ok(None);
    }
    let Some(plan) = Plan::measure(&src, info.size, threads)? else {
        cache::update(|s| s.rejected_files += 1);
        return Ok(None);
    };
    let ads = File::open(path, 2)?;
    Ok(Some(Candidate {
        src,
        info,
        plan,
        ads,
    }))
}

impl Candidate {
    pub fn commit(self) -> KResult<(u64, u64)> {
        let Self {
            src,
            info,
            mut plan,
            ads,
        } = self;
        let mut tag = tag_header();
        let mut committed = false;
        let result = (|| {
            if ads.info()?.id != info.id {
                return Err(BAD);
            }
            plan.commit(&src, &ads)?;
            let stored = ads.info()?.size;
            if stored + 8192 >= info.size {
                return Err(BAD);
            }
            tag[4..6].copy_from_slice(&(PAYLOAD_BYTES as u16).to_le_bytes());
            tag[24..32].copy_from_slice(&INDEX_MAGIC);
            put(&mut tag, 32, info.size);
            put(&mut tag, 40, stored);
            tag[48..].copy_from_slice(&plan.idx.id);
            src.ctl(0x900a4, &tag, &mut [])?;
            committed = true;
            src.flush()?;
            src.ctl(0x900c4, &[], &mut [])?;
            let mut range = [0; 16];
            put(&mut range, 8, info.size);
            src.ctl(0x980c8, &range, &mut [])?;
            src.flush()?;
            Ok((info.size, stored))
        })();
        if !committed {
            let _ = ads.discard();
        }
        drop(ads);
        src.stamp(&info)?;
        result
    }
}
