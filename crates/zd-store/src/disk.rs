//! ZDrive v2. Roots are published only after their dependencies are durable.
//! An invalid root fails closed. Never guess that an older root is safe after reclaim.
use super::*;
mod shrink;
const MAGIC: &[u8; 8] = b"ZDRIVE\0\x02";
// A required header feature. Older readers reject the volume before replay.
const WINDOWS_MAGIC: &[u8; 8] = b"ZDRIVE\x01\x02";
const PAGE: usize = 4096;
const START: u64 = 65536;
const MAX_META: usize = 32 << 20;
const MAX_CHAIN: usize = 4096;
pub(super) const INDEX_LIMIT: usize = 128 << 20;
const SNAPSHOT_EDITS: usize = 8192;

fn bad() -> StoreError {
    Corrupt("binary index".into())
}
fn encode<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    postcard::to_allocvec(v).map_err(|_| bad())
}
fn decode<T: serde::de::DeserializeOwned>(buf: &[u8]) -> Result<T> {
    let (value, remaining) = postcard::take_from_bytes(buf).map_err(|_| bad())?;
    if !remaining.is_empty() {
        return Err(bad());
    }
    Ok(value)
}
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Extent {
    pub(super) offset: u64,
    pub(super) len: u32,
}
impl Extent {
    fn end(self) -> Result<u64> {
        if self.offset < START || !self.offset.is_multiple_of(512) || self.len == 0 {
            return Err(bad());
        }
        self.offset
            .checked_add((self.len as u64).next_multiple_of(512))
            .filter(|&n| n < 1 << 60)
            .ok_or_else(bad)
    }
}
pub(super) fn read_bytes(f: &mut File, e: Extent, max: usize) -> Result<Vec<u8>> {
    if e.len as usize > max || e.end()? > f.metadata()?.len() {
        return Err(bad());
    }
    let mut bytes = vec![0; e.len as usize];
    f.seek(SeekFrom::Start(e.offset))?;
    f.read_exact(&mut bytes)?;
    Ok(bytes)
}
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Link {
    extent: Extent,
    hash: [u8; 32],
}
#[derive(Serialize, Deserialize)]
struct Root {
    generation: u64,
    head: Link,
    clean: bool,
    last: i64,
}
#[derive(Serialize, Deserialize)]
struct Header {
    volume: Volume,
    owner: Vec<u8>,
    rule: String,
}
#[derive(Serialize, Deserialize)]
struct Record {
    prev: Option<Link>,
    edits: Vec<Edit>,
}
fn page(v: &impl Serialize) -> Result<[u8; PAGE]> {
    page_with_magic(v, MAGIC)
}
fn page_with_magic(v: &impl Serialize, magic: &[u8; 8]) -> Result<[u8; PAGE]> {
    let data = encode(v)?;
    if data.len() > PAGE - 44 {
        return Err(Invalid);
    }
    let mut b = [0; PAGE];
    b[..8].copy_from_slice(magic);
    b[8..12].copy_from_slice(&(data.len() as u32).to_le_bytes());
    b[12..12 + data.len()].copy_from_slice(&data);
    let hash = blake3::hash(&b[..PAGE - 32]);
    b[PAGE - 32..].copy_from_slice(hash.as_bytes());
    Ok(b)
}
fn read_page<T: serde::de::DeserializeOwned>(f: &mut File, magic: &[u8; 8]) -> Result<T> {
    let mut b = [0; PAGE];
    f.read_exact(&mut b)?;
    if &b[..8] != magic {
        return Err(Version);
    }
    let len = u32::from_le_bytes(b[8..12].try_into().map_err(|_| bad())?) as usize;
    if len > PAGE - 44 || blake3::hash(&b[..PAGE - 32]).as_bytes() != &b[PAGE - 32..] {
        return Err(bad());
    }
    decode(&b[12..12 + len])
}

// Free space is derived from reachable extents. No persistent free list can
// disagree with the committed index after an interrupted write.
#[derive(Default)]
struct Arena {
    end: u64,
    holes: BTreeMap<u64, u64>,
}
impl Arena {
    fn allocate(&mut self, len: usize) -> Result<Extent> {
        let size = (len as u64).next_multiple_of(512);
        let gap = self
            .holes
            .iter()
            .find(|(s, e)| **e - **s >= size)
            .map(|(&s, &e)| (s, e));
        let offset = gap.map_or(self.end, |(s, _)| s);
        let range = Extent {
            offset,
            len: len.try_into().map_err(|_| Full)?,
        };
        let next = range.end()?;
        if let Some((s, e)) = gap {
            self.holes.remove(&s);
            if next < e {
                self.holes.insert(next, e);
            }
        } else {
            self.end = next
        }
        Ok(range)
    }
    fn free(&mut self, e: Extent) -> Result<(u64, u64)> {
        let (mut start, mut end) = (e.offset, e.end()?);
        if let Some((&s, &v)) = self.holes.range(..=start).next_back() {
            if v > start {
                return Err(bad());
            }
            if v == start {
                start = s;
                self.holes.remove(&s);
            }
        }
        if let Some((&s, &v)) = self.holes.range(start..).next() {
            if s < end {
                return Err(bad());
            }
            if s == end {
                end = v;
                self.holes.remove(&s);
            }
        }
        if end == self.end {
            self.end = start
        } else if end < self.end {
            self.holes.insert(start, end);
        } else {
            return Err(bad());
        }
        Ok((start, end))
    }
}
pub(super) struct Disk {
    pub writable: bool,
    arena: Arena,
    generation: u64,
    head: Option<Link>,
    metadata: Vec<Extent>,
    #[cfg(debug_assertions)]
    probe: Probe,
}
#[cfg(debug_assertions)]
#[derive(Default)]
struct Probe {
    armed: std::cell::Cell<Option<(usize, usize)>>,
    hit: std::cell::Cell<usize>,
    bytes: u64,
    syncs: std::cell::Cell<u64>,
}
#[cfg(debug_assertions)]
impl Store {
    pub fn arm(&mut self, point: usize, count: usize) {
        self.disk.probe.armed.set(Some((point, count)))
    }
    pub fn counters(&self) -> (usize, u64, u64) {
        let p = &self.disk.probe;
        (p.hit.get(), p.bytes, p.syncs.get())
    }
}
impl Disk {
    pub fn new(writable: bool) -> Self {
        Self {
            writable,
            arena: Arena {
                end: START,
                ..Arena::default()
            },
            generation: 0,
            head: None,
            metadata: vec![],
            #[cfg(debug_assertions)]
            probe: Probe::default(),
        }
    }
    pub fn initialize(
        &mut self,
        db: &mut Index,
        v: &Volume,
        root: Option<WindowsMetadata>,
    ) -> Result<()> {
        let header = Header {
            volume: v.clone(),
            owner: v.owner.clone(),
            rule: names::RULE.into(),
        };
        let f = db.file.get_mut().map_err(|_| bad())?;
        f.write_all(&page_with_magic(
            &header,
            if root.is_some() { WINDOWS_MAGIC } else { MAGIC },
        )?)?;
        let n = Node {
            id: ROOT,
            dir: true,
            eof: 0,
            attrs: 16,
            generation: 1,
            times: [now() as u64; 4],
            orphan: false,
            link: None,
        };
        let mut edits = vec![Edit::Set(n)];
        if let Some(metadata) = root {
            edits.push(Edit::Windows(ROOT, metadata));
        }
        let data = encode(&Record { prev: None, edits })?;
        let head = self.record(f, &data)?;
        f.sync_all()?;
        f.seek(SeekFrom::Start(PAGE as u64))?;
        for generation in 0..2 {
            f.write_all(&page(&Root {
                generation,
                head,
                last: 1,
                clean: true,
            })?)?;
        }
        f.sync_all()?;
        Ok(())
    }
    pub fn open(db: &mut Index, owner: Option<&[u8]>) -> Result<(Self, Volume)> {
        let f = db.file.get_mut().map_err(|_| bad())?;
        let mut prefix = [0; 8];
        f.read_exact(&mut prefix)?;
        f.rewind()?;
        let windows = &prefix == WINDOWS_MAGIC;
        let h: Header = read_page(f, if windows { WINDOWS_MAGIC } else { MAGIC })?;
        let mut volume = h.volume;
        volume.owner = h.owner;
        if !volume.valid() || h.rule != names::RULE {
            return Err(Version);
        }
        if owner.is_some_and(|s| s != volume.owner) {
            return Err(Denied);
        }
        let a: Root = read_page(f, MAGIC)?;
        let b: Root = read_page(f, MAGIC)?;
        if !a.generation.is_multiple_of(2)
            || b.generation.is_multiple_of(2)
            || a.generation.abs_diff(b.generation) != 1
        {
            return Err(bad());
        }
        let root = if a.generation > b.generation { a } else { b };
        volume.clean = root.clean;
        db.last = root.last;
        let mut disk = Self::new(owner.is_some());
        disk.generation = root.generation;
        disk.head = Some(root.head);
        let mut head = disk.head;
        let mut records = vec![];
        let mut budget = INDEX_LIMIT;
        while let Some(link) = head {
            if records.len() >= MAX_CHAIN {
                return Err(bad());
            }
            budget = budget
                .checked_sub(link.extent.len as usize)
                .ok_or_else(bad)?;
            let data = read_bytes(f, link.extent, MAX_META)?;
            if blake3::hash(&data).as_bytes() != &link.hash {
                return Err(bad());
            }
            // Follow links without retaining the decoded history in memory.
            head = postcard::take_from_bytes::<Option<Link>>(&data)
                .map_err(|_| bad())?
                .0;
            disk.metadata.push(link.extent);
            records.push(link);
        }
        let len = f.metadata()?.len();
        for link in records.into_iter().rev() {
            let data = read_bytes(db.file.get_mut().map_err(|_| bad())?, link.extent, MAX_META)?;
            if blake3::hash(&data).as_bytes() != &link.hash {
                return Err(bad());
            }
            let rec: Record = decode(&data)?;
            let mut dead = vec![];
            for edit in rec.edits {
                db.apply(edit, &mut dead)?
            }
        }
        if db.windows.len() != if windows { db.nodes.len() } else { 0 } {
            return Err(bad());
        }
        let mut live = disk.metadata.clone();
        live.extend(db.chunks.values().map(|b| b.extent));
        live.sort_unstable_by_key(|e| e.offset);
        for e in live {
            if e.offset < disk.arena.end || e.end()? > len {
                return Err(bad());
            }
            if e.offset > disk.arena.end {
                disk.arena.holes.insert(disk.arena.end, e.offset);
            }
            disk.arena.end = e.end()?;
        }
        Ok((disk, volume))
    }
    pub fn restore_sparse(&self, db: &mut Index) -> Result<()> {
        let f = db.file.get_mut().map_err(|_| bad())?;
        #[cfg(windows)]
        {
            // A copied container may have lost its NTFS sparse attribute.
            zd_platform::make_sparse(f)?;
            for (&start, &end) in &self.arena.holes {
                let lo = start.next_multiple_of(START);
                let hi = end / START * START;
                if lo < hi {
                    zd_platform::release_range(f, lo, hi)?
                }
            }
        }
        // This tail can only be the result of a failed pre-publication write
        // or a crash between publication and reclamation.
        if f.metadata()?.len() > self.arena.end {
            f.set_len(self.arena.end)?
        }
        Ok(())
    }
    fn transfer(&mut self, f: &mut File, offset: u64, bytes: &[u8]) -> Result<()> {
        #[cfg(debug_assertions)]
        {
            if offset >= START {
                self.probe.hit(1)?;
            }
            self.probe.hit(2)?;
            self.probe.hit(5)?;
        }
        f.seek(SeekFrom::Start(offset))?;
        f.write_all(bytes)?;
        #[cfg(debug_assertions)]
        {
            self.probe.bytes += bytes.len() as u64;
        }
        Ok(())
    }
    fn append(&mut self, f: &mut File, data: &[u8]) -> Result<Extent> {
        let e = self.arena.allocate(data.len())?;
        if f.metadata()?.len() < self.arena.end {
            f.set_len(self.arena.end)?;
        }
        self.transfer(f, e.offset, data)?;
        Ok(e)
    }
    fn record(&mut self, f: &mut File, data: &[u8]) -> Result<Link> {
        let extent = self.append(f, data)?;
        self.metadata.push(extent);
        Ok(Link {
            extent,
            hash: *blake3::hash(data).as_bytes(),
        })
    }
    fn sync(&self, f: &File) -> Result<()> {
        #[cfg(debug_assertions)]
        self.probe.hit(3)?;
        f.sync_all()?;
        #[cfg(debug_assertions)]
        self.probe.syncs.set(self.probe.syncs.get() + 1);
        Ok(())
    }
    pub fn flush(&self, db: &Index) -> Result<()> {
        #[cfg(debug_assertions)]
        self.probe.hit(4)?;
        let file = db.file.lock().map_err(|_| bad())?;
        self.sync(&file)
    }
    pub fn publish(
        &mut self,
        db: &mut Index,
        mut batch: Batch,
        last: i64,
        clean: bool,
        path: &Path,
        hooks: &Hooks,
    ) -> Result<()> {
        let generation = self.generation.checked_add(1).ok_or(Full)?;
        let mut retired = vec![];
        let bytes = self.metadata.iter().map(|e| e.len as usize).sum::<usize>();
        // Cut edits describe the suffix being discarded. Never copy its
        // descriptors into a fresh snapshot just to discard them on replay.
        let cuts: BTreeMap<_, _> = batch
            .edits
            .iter()
            .filter_map(|edit| match *edit {
                Edit::Cut(id, first) => Some((id, first)),
                _ => None,
            })
            .collect();
        let large_cut = cuts.iter().any(|(&id, &first)| {
            db.chunks
                .range((id, first)..=(id, u64::MAX))
                .nth(15)
                .is_some()
        });
        let compact =
            large_cut || clean || self.metadata.len() >= 512 || bytes > INDEX_LIMIT - MAX_META;
        let mut prev = self.head;
        let f = db.file.get_mut().map_err(|_| bad())?;
        if compact {
            retired.append(&mut self.metadata);
            prev = None;
            // Snapshot in bounded records. Even a large virtual drive must
            // never need a second full in-memory copy of the namespace.
            let mut snapshot = db
                .nodes
                .values()
                .cloned()
                .map(Edit::Set)
                .chain(
                    db.windows
                        .iter()
                        .map(|(&id, data)| Edit::Windows(id, data.clone())),
                )
                .chain(
                    db.chunks
                        .iter()
                        .filter(|&(&(id, i), _)| cuts.get(&id).is_none_or(|&first| i < first))
                        .map(|(&(id, i), b)| Edit::Put(id, i, Some(b.clone()))),
                );
            let mut total = 0;
            loop {
                // Bound records even when every descriptor is the maximum size.
                let limit = if db.windows.is_empty() {
                    SNAPSHOT_EDITS
                } else {
                    384
                };
                let edits = snapshot.by_ref().take(limit).collect::<Vec<_>>();
                if edits.is_empty() {
                    break;
                }
                let data = encode(&Record { prev, edits })?;
                total += data.len();
                if data.len() > MAX_META
                    || total > INDEX_LIMIT - MAX_META
                    || self.metadata.len() >= MAX_CHAIN - 1
                {
                    return Err(Full);
                }
                require_volume_space(path, data.len() as u64 + (1 << 20))?;
                prev = Some(self.record(f, &data)?);
            }
        }
        for (id, i, b) in batch.writes {
            let desc = match b {
                None => None,
                Some(b) => Some(Block {
                    extent: self.append(f, &b.payload)?,
                    codec: b.codec,
                    digest: b.digest,
                }),
            };
            batch.edits.push(Edit::Put(id, i, desc));
        }
        let rec = Record {
            prev,
            edits: batch.edits,
        };
        let data = encode(&rec)?;
        if data.len() > MAX_META {
            return Err(Full);
        }
        require_volume_space(path, data.len() as u64 + (1 << 20))?;
        let head = self.record(f, &data)?;
        self.sync(f)?;
        hooks.hit(Point::DataDurable)?;
        let root = Root {
            generation,
            head,
            last,
            clean,
        };
        self.transfer(f, (1 + generation % 2) * PAGE as u64, &page(&root)?)?;
        hooks.hit(Point::RootWritten)?;
        self.sync(f)?;
        hooks.hit(Point::RootDurable)?;
        self.head = Some(head);
        self.generation = generation;
        db.last = last;
        for edit in rec.edits {
            db.apply(edit, &mut retired)?
        }
        // The new root is durable. Only now may a freed byte be overwritten.
        let f = db.file.get_mut().map_err(|_| bad())?;
        hooks.hit(Point::BeforeReclaim)?;
        let mut ranges = vec![];
        for e in retired {
            ranges.push(self.arena.free(e)?);
        }
        if f.metadata()?.len() > self.arena.end {
            f.set_len(self.arena.end)?;
        }
        #[cfg(windows)]
        {
            // Coalesce neighboring extents before issuing expensive sparse controls.
            // Many adjacent retired blocks can produce nested ranges.
            // Visit the widest range for each start first so it is punched once.
            ranges.sort_unstable_by_key(|&(start, end)| (start, std::cmp::Reverse(end)));
            let mut last_end = 0;
            for (start, end) in ranges {
                let lo = start.next_multiple_of(START).max(last_end);
                let hi = end.min(self.arena.end) / START * START;
                if lo < hi {
                    zd_platform::release_range(f, lo, hi)?;
                    last_end = hi;
                }
            }
        }
        hooks.hit(Point::AfterReclaim)
    }
}
#[cfg(debug_assertions)]
impl Probe {
    fn hit(&self, id: usize) -> Result<()> {
        if let Some((point, left)) = self.armed.get()
            && point == id
        {
            if left > 1 {
                self.armed.set(Some((point, left - 1)))
            } else {
                self.hit.set(id);
                self.armed.set(None);
                return Err(match id {
                    1 => Full,
                    5 => Denied,
                    _ => std::io::Error::other("injected fixture I/O fault").into(),
                });
            }
        }
        Ok(())
    }
}
