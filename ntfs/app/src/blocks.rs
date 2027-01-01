//! Read-only decoder for explicit offline recovery and inspection.
use anyhow::{Context, Result, ensure};

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    ops::Range,
};
use zd_wire::{BLOCK, INDEX_MAGIC, LIMIT};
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
#[derive(Clone, Default, Debug, PartialEq)]
struct Entry {
    at: u64,
    len: u64,
    digest: Hash,
}
#[derive(Clone)]
pub struct Index {
    pub size: u64,
    table: u64,
    entries: Vec<Entry>,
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
            table,
            entries,
        };
        ensure!(
            index.occupied().windows(2).all(|w| w[0].end <= w[1].start),
            "Overlapping extents"
        );
        Ok(index)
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
