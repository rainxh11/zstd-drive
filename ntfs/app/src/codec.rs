use anyhow::{Result, ensure};
use std::io::{Read, Write};
use zd_wire::INDEX_MAGIC;

const CHUNK: usize = 1024 * 1024;
pub const LIMIT: u64 = 1024 * 1024 * 1024;

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Record {
    pub size: u64,
    pub stored: u64,
    pub digest: [u8; 32],
    pub indexed: bool,
}
impl Record {
    pub fn encode(self) -> [u8; 56] {
        let mut b = [0; 56];
        b[..8].copy_from_slice(if self.indexed {
            &INDEX_MAGIC
        } else {
            b"ZSTD030\0"
        });
        b[8..16].copy_from_slice(&self.size.to_le_bytes());
        b[16..24].copy_from_slice(&self.stored.to_le_bytes());
        b[24..].copy_from_slice(&self.digest);
        b
    }
    pub fn parse(b: &[u8]) -> Result<Self> {
        ensure!(
            b.len() == 56 && (b[..8] == INDEX_MAGIC || &b[..8] == b"ZSTD030\0"),
            "Unknown ZstdDrive format"
        );
        let r = Self {
            indexed: b[..8] == INDEX_MAGIC,
            size: u64::from_le_bytes(b[8..16].try_into()?),
            stored: u64::from_le_bytes(b[16..24].try_into()?),
            digest: b[24..].try_into()?,
        };
        ensure!(
            (1..=LIMIT).contains(&r.size) && r.stored > 4 && r.stored < r.size,
            "Invalid sizes"
        );
        Ok(r)
    }
}

pub fn decode(mut stream: impl Read, mut dest: impl Write, record: Record) -> Result<()> {
    let mut hash = blake3::Hasher::new();
    let mut left = record.size as usize;
    let mut count = 0;
    while left != 0 {
        let mut header = [0; 4];
        stream.read_exact(&mut header)?;
        let n = u32::from_le_bytes(header) as usize;
        count += 4 + n as u64;
        ensure!(
            n > 0 && n <= zstd::zstd_safe::compress_bound(CHUNK) && count <= record.stored,
            "Invalid Zstd frame size"
        );
        let mut frame = vec![0; n];
        stream.read_exact(&mut frame)?;
        let expected = left.min(CHUNK);
        let out = zstd::bulk::decompress(&frame, expected)?;
        ensure!(out.len() == expected, "Truncated Zstd frame");
        hash.update(&out);
        dest.write_all(&out)?;
        left -= expected;
    }
    ensure!(
        count == record.stored
            && stream.read(&mut [0])? == 0
            && hash.finalize().as_bytes() == &record.digest,
        "Payload verification failed"
    );
    Ok(())
}
