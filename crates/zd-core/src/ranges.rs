use super::*;

#[derive(Clone, Copy, Debug)]
pub struct ByteRange {
    pub offset: u64,
    pub len: usize,
}
impl ByteRange {
    pub fn end(self) -> Result<u64> {
        self.offset
            .checked_add(self.len as u64)
            .filter(|&end| end <= i64::MAX as u64)
            .ok_or(Invalid)
    }
}

#[allow(clippy::too_many_arguments)]
fn save(
    c: &Index,
    policy: &Policy,
    batch: &mut Batch,
    v: &Volume,
    h: &Hooks,
    id: NodeId,
    i: u64,
    bytes: &[u8],
    raw: bool,
) -> Result<()> {
    h.hit(Point::BeforeChunk)?;
    batch.write(id, i, policy.encode(c, v, (id, i), bytes, raw)?);
    h.hit(Point::AfterChunk)
}
pub fn read(c: &Index, v: &Volume, id: NodeId, offset: u64, out: &mut [u8]) -> Result<usize> {
    read_observed(c, v, id, offset, out, |_, _| {})
}
pub fn read_observed(
    c: &Index,
    v: &Volume,
    id: NodeId,
    offset: u64,
    out: &mut [u8],
    mut observe: impl FnMut(Frame, std::sync::Arc<[u8]>),
) -> Result<usize> {
    let n = node(c, id)?;
    if n.dir {
        return Err(IsDir);
    }
    let len = n.eof.saturating_sub(offset).min(out.len() as u64) as usize;
    if len == 0 {
        return Ok(0);
    }
    let size = v.chunk as u64;
    let end = offset + len as u64;
    for i in offset / size..=(end - 1) / size {
        let b = c.cached(v, id, i, n.generation, &mut observe)?;
        let start = i * size;
        let lo = offset.max(start);
        let hi = end.min(start + size);
        out[(lo - offset) as usize..(hi - offset) as usize]
            .copy_from_slice(&b[(lo - start) as usize..(hi - start) as usize]);
    }
    Ok(len)
}

fn eof(batch: &mut Batch, h: &Hooks, mut n: Node, end: u64, t: i64) -> Result<()> {
    h.hit(Point::BeforeEof)?;
    n.eof = end;
    n.attrs |= 32;
    n.times[2..].fill(t as u64);
    n.generation = n.generation.checked_add(1).ok_or(Full)?;
    batch.set(n);
    h.hit(Point::AfterEof)
}
/// A write already admitted on the caller's thread. None means append.
#[derive(Clone, Copy)]
pub struct WriteRequest<'a> {
    pub id: NodeId,
    pub offset: Option<u64>,
    pub data: &'a [u8],
    pub constrained: bool,
}

#[allow(clippy::too_many_arguments)]
fn apply_write(
    policy: &Policy,
    c: &Index,
    batch: &mut Batch,
    v: &Volume,
    h: &Hooks,
    t: i64,
    raw: bool,
    used: u64,
    request: WriteRequest<'_>,
) -> Result<(usize, u64)> {
    let WriteRequest {
        id,
        offset,
        data,
        constrained,
    } = request;
    let n = node(c, id)?;
    if c.windows(id).is_some_and(|m| m.symlink.is_some()) {
        return Err(Denied);
    }
    if n.dir {
        return Err(IsDir);
    }
    // Access was granted when the handle opened. Attribute changes do not revoke it.
    let offset = offset.unwrap_or(n.eof);
    let len = if constrained {
        n.eof.saturating_sub(offset).min(data.len() as u64) as usize
    } else {
        data.len()
    };
    if len == 0 {
        return Ok((0, used));
    }
    let end = ByteRange { offset, len }.end()?;
    let new = end.max(n.eof);
    let usage = (used - n.eof)
        .checked_add(new)
        .filter(|&u| u <= v.quota)
        .ok_or(Full)?;
    let size = v.chunk as u64;
    let mut i = offset / size;
    while i * size < end {
        let start = i * size;
        let lo = offset.max(start);
        let hi = end.min(start + size);
        let src = &data[(lo - offset) as usize..(hi - offset) as usize];
        if !raw && src.len() == v.chunk && end - hi >= size {
            h.hit(Point::BeforeChunk)?;
            // Limit each window to 64 frames and 8 MiB, even for large direct writes.
            let count = ((end - start) / size).min(64).min((8 << 20) / size) as usize;
            let pos = (start - offset) as usize;
            let frames = policy.encode_full(c, v, id, i, &data[pos..pos + count * v.chunk])?;
            for (n, frame) in frames.into_iter().enumerate() {
                if n != 0 {
                    h.hit(Point::BeforeChunk)?;
                }
                batch.write(id, i, frame);
                h.hit(Point::AfterChunk)?;
                i += 1;
            }
            continue;
        } else if src.len() == v.chunk {
            save(c, policy, batch, v, h, id, i, src, raw)?
        } else {
            let mut b = c.load(v, id, i)?;
            b[(lo - start) as usize..(hi - start) as usize].copy_from_slice(src);
            save(c, policy, batch, v, h, id, i, &b, raw)?;
        }
        i += 1;
    }
    eof(batch, h, n, new, t)?;
    Ok((len, usage))
}

impl Engine {
    fn resize_usage(&self, old: u64, new: u64) -> Result<u64> {
        if new > i64::MAX as u64 {
            return Err(Invalid);
        }
        (self.used - old)
            .checked_add(new)
            .filter(|&u| u <= self.store.volume.quota)
            .ok_or(Full)
    }
    pub fn write(
        &mut self,
        id: NodeId,
        offset: Option<u64>,
        data: &[u8],
        constrained: bool,
    ) -> Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        let raw = self.raw;
        let policy = self.policy.clone();
        let used = self.used;
        let request = WriteRequest {
            id,
            offset,
            data,
            constrained,
        };
        let (len, usage) = self.change(|c, batch, v, h, t| {
            apply_write(&policy, c, batch, v, h, t, raw, used, request)
        })?;
        self.used = usage;
        Ok(len)
    }

    /// Direct replay experiment. Accept only independent, already ready
    /// operations. No waiting, no reordering, and no flush inside a group.
    /// The caller receives all counts after commit, or one error for all writes.
    pub fn write_group(&mut self, requests: &[WriteRequest<'_>]) -> Result<Vec<usize>> {
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        if requests.len() > 64 {
            return Err(Invalid);
        }
        let mut total = 0usize;
        for (i, r) in requests.iter().enumerate() {
            if r.data.is_empty() || requests[..i].iter().any(|other| other.id == r.id) {
                return Err(Invalid);
            }
            total = total
                .checked_add(r.data.len())
                .filter(|&n| n <= 1 << 20)
                .ok_or(Invalid)?;
        }
        let raw = self.raw;
        let policy = self.policy.clone();
        let mut used = self.used;
        let counts = self.change(|c, batch, v, h, t| {
            let mut counts = Vec::with_capacity(requests.len());
            for &request in requests {
                let (n, after) = apply_write(&policy, c, batch, v, h, t, raw, used, request)?;
                used = after;
                counts.push(n);
            }
            Ok(counts)
        })?;
        self.used = used;
        Ok(counts)
    }
    pub fn truncate(&mut self, id: NodeId, new: u64, attrs: Option<u32>) -> Result<()> {
        if self.db().windows(id).is_some_and(|m| m.symlink.is_some()) {
            return Err(Denied);
        }
        let mut n = node(self.db(), id)?;
        if n.dir {
            return Err(IsDir);
        }
        // Access was granted when the handle opened. Attribute changes do not revoke it.
        let usage = self.resize_usage(n.eof, new)?;
        let raw = self.raw;
        let policy = self.policy.clone();
        self.change(|c, batch, v, h, t| {
            if n.eof > new {
                let size = v.chunk as u64;
                h.hit(Point::BeforeChunk)?;
                batch.cut(id, new.div_ceil(size));
                h.hit(Point::AfterChunk)?;
                if !new.is_multiple_of(size) {
                    let mut b = c.load(v, id, new / size)?;
                    b[(new % size) as usize..].fill(0);
                    save(c, &policy, batch, v, h, id, new / size, &b, raw)?;
                }
            }
            n.attrs = attrs.unwrap_or(n.attrs) & !0x90;
            eof(batch, h, n, new, t)
        })?;
        self.used = usage;
        Ok(())
    }
}
