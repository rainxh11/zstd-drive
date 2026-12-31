//! Indexed, copy-on-write ADS. Two independently checksummed 4 KiB header
//! sectors point to immutable snapshots. Preserve the entire active generation
//! until all changed frames and their new index have reached stable storage.
use crate::codec::Record;
use anyhow::{Context, Result, ensure};
use rayon::prelude::*;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    ops::Range,
};
use zd_wire::{APPEND, BLOCK, INDEX_MAGIC, LIMIT};
const SECTOR: u64 = 4096;
const START: u64 = 2 * SECTOR;
const ENTRY: usize = 48;
type Hash = [u8; 32];
fn hash(data: &[u8]) -> Hash {
    *blake3::hash(data).as_bytes()
}
fn u64at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn read(f: &mut File, at: u64, n: usize) -> Result<Vec<u8>> {
    f.seek(SeekFrom::Start(at))?;
    let mut b = vec![0; n];
    f.read_exact(&mut b)?;
    Ok(b)
}
fn write(f: &mut File, at: u64, b: &[u8]) -> Result<()> {
    f.seek(SeekFrom::Start(at))?;
    f.write_all(b)?;
    Ok(())
}
#[derive(Clone, Default, Debug, PartialEq)]
struct Entry {
    at: u64,
    len: u64,
    digest: Hash,
}
#[derive(Clone)]
pub struct Index {
    pub size: u64,
    id: Hash,
    generation: u64,
    table: u64,
    entries: Vec<Entry>,
}
fn encode(raw: &[u8]) -> Result<(Vec<u8>, Hash)> {
    let mut input = vec![0; BLOCK];
    input[..raw.len()].copy_from_slice(raw);
    let digest = hash(&input);
    let frame = zstd::bulk::compress(&input, 3)?;
    Ok((if frame.len() < BLOCK { frame } else { input }, digest))
}
fn count(size: u64) -> usize {
    size.div_ceil(BLOCK as u64) as usize
}

impl Index {
    fn occupied(&self) -> Vec<Range<u64>> {
        let mut v: Vec<_> = self
            .entries
            .iter()
            .filter(|e| e.len > 0)
            .map(|e| e.at..e.at + e.len)
            .collect();
        if !self.entries.is_empty() {
            v.push(self.table..self.table + (self.entries.len() * ENTRY) as u64)
        }
        v.sort_unstable_by_key(|r| r.start);
        v
    }
    pub fn load(f: &mut File, id: Hash) -> Result<Self> {
        let headers = read(f, 0, START as usize)?;
        let h = headers
            .as_chunks::<{ SECTOR as usize }>()
            .0
            .iter()
            .filter(|h| h[..8] == INDEX_MAGIC && h[8..40] == id && hash(&h[..96]) == h[96..128])
            .max_by_key(|h| u64at(*h, 40))
            .context("No valid block index header")?;
        let generation = u64at(h, 40);
        let size = u64at(h, 48);
        let table = u64at(h, 56);
        let end = f.metadata()?.len();
        ensure!(
            size <= LIMIT
                && table >= START
                && table <= end
                && (count(size) * ENTRY) as u64 <= end - table,
            "Invalid table range"
        );
        let b = read(f, table, count(size) * ENTRY)?;
        ensure!(hash(&b) == h[64..96], "Index checksum mismatch");
        let mut entries = Vec::with_capacity(count(size));
        for bytes in b.as_chunks::<ENTRY>().0 {
            let e = Entry {
                at: u64at(bytes, 0),
                len: u64at(bytes, 8),
                digest: bytes[16..48].try_into()?,
            };
            if e.len == 0 {
                ensure!(e == Entry::default(), "Invalid hole")
            } else {
                ensure!(
                    e.at >= START && e.at <= end && e.len <= BLOCK as u64 && e.len <= end - e.at,
                    "Invalid frame extent"
                )
            }
            entries.push(e);
        }
        let index = Self {
            size,
            id,
            generation,
            table,
            entries,
        };
        ensure!(
            index.occupied().windows(2).all(|w| w[0].end <= w[1].start),
            "Overlapping extents"
        );
        Ok(index)
    }
    fn publish(&mut self, f: &mut File, at: u64) -> Result<()> {
        let mut b = Vec::with_capacity(self.entries.len() * ENTRY);
        for e in &self.entries {
            b.extend(e.at.to_le_bytes());
            b.extend(e.len.to_le_bytes());
            b.extend(e.digest);
        }
        write(f, at, &b)?;
        f.sync_all()?;
        let gen_next = self
            .generation
            .checked_add(1)
            .context("Generation exhausted")?;
        let mut h = [0u8; SECTOR as usize];
        h[..8].copy_from_slice(&INDEX_MAGIC);
        h[8..40].copy_from_slice(&self.id);
        h[40..48].copy_from_slice(&gen_next.to_le_bytes());
        h[48..56].copy_from_slice(&self.size.to_le_bytes());
        h[56..64].copy_from_slice(&at.to_le_bytes());
        h[64..96].copy_from_slice(&hash(&b));
        let seal = hash(&h[..96]);
        h[96..128].copy_from_slice(&seal);
        write(f, (gen_next % 2) * SECTOR, &h)?;
        f.sync_all()?;
        self.generation = gen_next;
        self.table = at;
        Ok(())
    }
    pub fn create(
        src: &mut File,
        f: &mut File,
        size: u64,
        pool: &rayon::ThreadPool,
    ) -> Result<Record> {
        ensure!((1..=LIMIT).contains(&size) && f.metadata()?.len() == 0);
        let mut id = [0u8; 32];
        getrandom::fill(&mut id).map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut idx = Self {
            size,
            id,
            generation: 0,
            table: 0,
            entries: Vec::with_capacity(count(size)),
        };
        let mut at = START;
        let mut left = size as usize;
        let mut buf = vec![0; left.min(pool.current_num_threads() * BLOCK * 4)];
        while left != 0 {
            let n = left.min(buf.len());
            src.read_exact(&mut buf[..n])?;
            let batch = pool.install(|| {
                buf[..n]
                    .par_chunks(BLOCK)
                    .map(encode)
                    .collect::<Result<Vec<_>>>()
            })?;
            for (frame, digest) in batch {
                write(f, at, &frame)?;
                let len = frame.len() as u64;
                idx.entries.push(Entry { at, len, digest });
                at += len;
            }
            left -= n;
        }
        idx.publish(f, at)?;
        Ok(Record {
            size,
            stored: f.metadata()?.len(),
            digest: id,
            indexed: true,
        })
    }
    fn block(&self, f: &mut File, index: usize) -> Result<Vec<u8>> {
        let e = &self.entries[index];
        if e.len == 0 {
            return Ok(vec![0; BLOCK]);
        }
        let frame = read(f, e.at, e.len as usize)?;
        let raw = if frame.len() == BLOCK {
            frame
        } else {
            zstd::bulk::decompress(&frame, BLOCK)?
        };
        ensure!(
            raw.len() == BLOCK && hash(&raw) == e.digest,
            "Block {index} failed verification"
        );
        Ok(raw)
    }
    pub fn read_at(&self, f: &mut File, offset: u64, n: usize) -> Result<Vec<u8>> {
        let mut left = n.min(self.size.saturating_sub(offset) as usize);
        let mut out = Vec::with_capacity(left);
        let mut pos = offset as usize;
        while left > 0 {
            let raw = self.block(f, pos / BLOCK)?;
            let start = pos % BLOCK;
            let take = left.min(BLOCK - start);
            out.extend_from_slice(&raw[start..start + take]);
            left -= take;
            pos += take;
        }
        Ok(out)
    }
    // A None patch means resize. Except for a partial last block on shrink,
    // zero extension is metadata only. Aligned whole blocks need no old read.
    pub fn change(&self, f: &mut File, offset: u64, patch: Option<&[u8]>) -> Result<Self> {
        let pos = if offset == APPEND && patch.is_some() {
            self.size
        } else {
            offset
        };
        let size = if let Some(p) = patch {
            ensure!(!p.is_empty());
            self.size
                .max(pos.checked_add(p.len() as u64).context("Write overflow")?)
        } else {
            pos
        };
        ensure!(size <= LIMIT, "File exceeds size limit");
        let mut next = self.clone();
        next.size = size;
        next.entries.resize(count(size), Entry::default());
        // Reclaim gaps only from older, inactive generations. Allocate new
        // extents in ascending order so they cannot overlap one another.
        let used = self.occupied();
        let mut cursor = START;
        let mut extents = used.iter().peekable();
        let mut allocate = |n: u64| {
            while let Some(r) = extents.peek() {
                if cursor + n <= r.start {
                    break;
                }
                cursor = cursor.max(r.end);
                extents.next();
            }
            let at = cursor;
            cursor += n;
            at
        };
        let start = pos as usize;
        let end = match patch {
            Some(p) => start + p.len(),
            None if size < self.size && !start.is_multiple_of(BLOCK) => {
                start.next_multiple_of(BLOCK)
            }
            None => start,
        };
        let mut p = start;
        while p < end {
            let i = p / BLOCK;
            let within = p % BLOCK;
            let take = (BLOCK - within).min(end - p);
            let mut raw = if take == BLOCK || i >= self.entries.len() {
                vec![0; BLOCK]
            } else {
                self.block(f, i)?
            };
            if let Some(bytes) = patch {
                raw[within..within + take].copy_from_slice(&bytes[p - start..p - start + take])
            } else {
                raw[within..].fill(0)
            }
            let (frame, digest) = encode(&raw)?;
            let len = frame.len() as u64;
            let at = allocate(len);
            write(f, at, &frame)?;
            next.entries[i] = Entry { at, len, digest };
            p += take;
        }
        next.publish(f, allocate((next.entries.len() * ENTRY) as u64))?;
        Ok(next)
    }
    pub fn extract(&self, f: &mut File, mut out: impl Write) -> Result<Hash> {
        let mut hash = blake3::Hasher::new();
        for i in 0..self.entries.len() {
            let raw = self.block(f, i)?;
            let data = &raw[..BLOCK.min(self.size as usize - i * BLOCK)];
            hash.update(data);
            out.write_all(data)?;
        }
        Ok(*hash.finalize().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> (File, Record, Vec<u8>) {
        let raw = (0..BLOCK * 5 + 23)
            .map(|i| (i % 251) as u8)
            .collect::<Vec<_>>();
        let mut src = tempfile::tempfile().unwrap();
        src.write_all(&raw).unwrap();
        src.rewind().unwrap();
        let mut f = tempfile::tempfile().unwrap();
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap();
        let r = Index::create(&mut src, &mut f, raw.len() as u64, &pool).unwrap();
        (f, r, raw)
    }
    #[test]
    fn offset_updates_and_holes() {
        let (mut f, r, mut raw) = sample();
        let mut idx = Index::load(&mut f, r.digest).unwrap();
        for (at, n) in [
            (BLOCK - 7, 20),
            (2 * BLOCK, BLOCK),
            (5 * BLOCK, 31),
            (8 * BLOCK, 9),
            (0, 1),
        ] {
            let patch = vec![177; n];
            let old = idx.entries.clone();
            idx.change(&mut f, at as u64, Some(&patch)).unwrap();
            idx = Index::load(&mut f, r.digest).unwrap();
            for (i, e) in old.iter().enumerate() {
                if (i + 1) * BLOCK <= at || i * BLOCK >= at + n {
                    assert_eq!(e, &idx.entries[i]);
                }
            }
            raw.resize(raw.len().max(at + n), 0);
            raw[at..at + n].copy_from_slice(&patch);
            assert_eq!(idx.read_at(&mut f, 0, raw.len() + 19).unwrap(), raw);
        }
        idx = idx.change(&mut f, (BLOCK + 7) as u64, None).unwrap();
        idx = idx.change(&mut f, (BLOCK * 3) as u64, None).unwrap();
        idx = idx.change(&mut f, APPEND, Some(b"tail")).unwrap();
        raw.truncate(BLOCK + 7);
        raw.resize(BLOCK * 3, 0);
        raw.extend(b"tail");
        assert_eq!(idx.read_at(&mut f, 0, raw.len()).unwrap(), raw);
        assert!(idx.read_at(&mut f, idx.size, 8).unwrap().is_empty());
        assert!(idx.change(&mut f, LIMIT, Some(b"x")).is_err());
    }
    #[test]
    fn unrelated_corruption_is_never_decoded() {
        let (mut f, r, raw) = sample();
        let idx = Index::load(&mut f, r.digest).unwrap();
        write(&mut f, idx.entries[0].at, &[0; 16]).unwrap();
        assert!(idx.read_at(&mut f, 0, 1).is_err());
        assert_eq!(
            idx.read_at(&mut f, BLOCK as u64, 25).unwrap(),
            raw[BLOCK..BLOCK + 25]
        );
        let next = idx.change(&mut f, 0, Some(&vec![3; BLOCK])).unwrap();
        assert_eq!(next.read_at(&mut f, 0, 1).unwrap(), [3]);
        write(&mut f, next.table, &[255; 12]).unwrap();
        assert!(Index::load(&mut f, r.digest).is_err());
    }
    #[test]
    fn interrupted_publish_keeps_previous_generation() {
        let (mut f, r, raw) = sample();
        let idx = Index::load(&mut f, r.digest).unwrap();
        let next = idx.change(&mut f, 4095, Some(&[0; 100])).unwrap();
        write(&mut f, next.generation % 2 * SECTOR, &[0; 32]).unwrap();
        let old = Index::load(&mut f, r.digest).unwrap();
        assert_eq!(old.read_at(&mut f, 0, raw.len()).unwrap(), raw);
    }
    #[test]
    fn fixture_is_compressible() {
        let data = (0..16 * 1024 * 1024u32)
            .map(|i| ((i.wrapping_mul(397) ^ ((i >> 12) * 7)) % 251) as u8)
            .collect::<Vec<_>>();
        let size = data
            .chunks(BLOCK)
            .map(|b| encode(b).unwrap().0.len() + ENTRY)
            .sum::<usize>()
            + START as usize;
        assert!(size + 8192 < data.len(), "stored {size}");
    }
}
