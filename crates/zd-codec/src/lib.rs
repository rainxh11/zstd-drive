#![forbid(unsafe_code)]
use zstd::{bulk, zstd_safe as z};

#[derive(Debug, thiserror::Error)]
#[error("invalid or damaged chunk")]
pub struct Damaged;

#[derive(Clone, Copy)]
pub struct Address<'a> {
    pub uuid: &'a [u8; 16],
    pub file: u64,
    pub index: u64,
    pub size: usize,
}

// One single-threaded context per encoder thread, reset before every independent frame.
thread_local! {
    static ENCODER: std::cell::RefCell<Option<bulk::Compressor<'static>>> = const { std::cell::RefCell::new(None) };
}
fn compress(data: &[u8], level: i32) -> std::io::Result<Vec<u8>> {
    ENCODER.with_borrow_mut(|slot| {
        if slot.is_none() {
            *slot = Some(bulk::Compressor::new(level)?);
        }
        let c = slot.as_mut().ok_or(std::io::ErrorKind::Other)?;
        c.set_compression_level(level)?;
        c.set_parameter(z::CParameter::ContentSizeFlag(true))?;
        c.compress(data)
    })
}
fn bounded(frame: &[u8], size: usize) -> bool {
    if !frame.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) || frame.len() < 6 || frame[4] & 0xb != 0 {
        return false;
    }
    // Single-segment windows equal the separately checked content size.
    if frame[4] & 32 == 0 {
        let base = 1u64 << (10 + (frame[5] >> 3));
        if base + base / 8 * u64::from(frame[5] & 7) > size as u64 {
            return false;
        }
    }
    true
}
pub struct Chunk {
    pub codec: i64,
    pub digest: [u8; 32],
    pub payload: Vec<u8>,
}
impl Address<'_> {
    fn digest(self, bytes: &[u8]) -> [u8; 32] {
        *blake3::Hasher::new()
            .update(self.uuid)
            .update(&self.file.to_le_bytes())
            .update(&self.index.to_le_bytes())
            .update(bytes)
            .finalize()
            .as_bytes()
    }
    fn valid(self) -> bool {
        matches!(self.size, 16384 | 65536 | 131072 | 262144)
    }
    pub fn encode(self, bytes: &[u8], level: i32) -> std::io::Result<Option<Chunk>> {
        if !self.valid() || bytes.len() != self.size || !matches!(level, -5 | -3 | -1 | 0..=9) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        if bytes.iter().all(|b| *b == 0) {
            return Ok(None);
        }
        let mut payload = if level == 0 {
            Vec::new()
        } else {
            compress(bytes, level)?
        };
        let raw = level == 0
            || payload.len() + 128.max(self.size.div_ceil(50)) > self.size
            || payload.len().next_multiple_of(512) >= self.size;
        if raw {
            payload = bytes.to_vec()
        }
        Ok(Some(Chunk {
            codec: i64::from(!raw),
            digest: self.digest(bytes),
            payload,
        }))
    }
    pub fn decode(
        self,
        codec: i64,
        plain: i64,
        digest: &[u8],
        payload: &[u8],
    ) -> Result<Vec<u8>, Damaged> {
        if !self.valid()
            || plain != self.size as i64
            || payload.is_empty()
            || payload.len() > self.size
        {
            return Err(Damaged);
        }
        let bytes = match codec {
            0 if payload.len() == self.size => payload.to_vec(),
            1 if bounded(payload, self.size)
                && z::find_frame_compressed_size(payload) == Ok(payload.len())
                && z::get_frame_content_size(payload).ok() == Some(Some(self.size as u64)) =>
            {
                let mut d = bulk::Decompressor::new().map_err(|_| Damaged)?;
                d.set_parameter(z::DParameter::WindowLogMax(self.size.ilog2()))
                    .map_err(|_| Damaged)?;
                d.decompress(payload, self.size).map_err(|_| Damaged)?
            }
            _ => return Err(Damaged),
        };
        if bytes.len() != self.size || self.digest(&bytes) != digest {
            return Err(Damaged);
        }
        Ok(bytes)
    }
}

#[test]
fn round_trip() {
    let mut seed = 231u64;
    for size in [16384, 65536, 131072, 262144] {
        let a = Address {
            uuid: &[2; 16],
            file: 1,
            index: 0,
            size,
        };
        let mut b = vec![0; size];
        assert!(a.encode(&b, 3).unwrap().is_none());
        b[1] = 1;
        for expected in [1, 0] {
            let mut c = a.encode(&b, 3).unwrap().unwrap();
            assert_eq!(c.codec, expected);
            let decode = |a: Address<'_>, p: &[u8]| a.decode(c.codec, size as i64, &c.digest, p);
            assert_eq!(decode(a, &c.payload).unwrap(), b);
            assert!(decode(Address { file: 2, ..a }, &c.payload).is_err());
            c.payload.push(0);
            assert!(decode(a, &c.payload).is_err());
            c.payload.pop();
            c.payload[1] ^= 1;
            assert!(decode(a, &c.payload).is_err());
            for x in &mut b {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                *x = seed as u8
            }
        }
    }
}
#[test]
fn independent_frames() {
    for size in [16384, 65536, 131072, 262144] {
        let a = Address {
            uuid: &[3; 16],
            file: 8,
            index: 5,
            size,
        };
        let mut data = vec![0; size];
        for (i, b) in data[..size - 17].iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        for level in [-5, -3, -1, 1, 3, 5] {
            let c = a.encode(&data, level).unwrap().unwrap();
            assert_eq!(c.codec, 1);
            assert_eq!(
                a.decode(1, size as i64, &c.digest, &c.payload).unwrap(),
                data
            );
            for mut bad in [c.payload.clone(), c.payload.repeat(2)] {
                bad[4] |= 1;
                assert!(a.decode(1, size as i64, &c.digest, &bad).is_err());
            }
            let mut bad = c.payload.clone();
            bad[4] &= !32;
            bad.insert(5, 0xf8);
            assert!(a.decode(1, size as i64, &c.digest, &bad).is_err());
            assert!(a.decode(2, size as i64, &c.digest, &c.payload).is_err());
            assert!(
                a.decode(1, size as i64, &c.digest, &c.payload.repeat(2))
                    .is_err()
            );
        }
    }
}
