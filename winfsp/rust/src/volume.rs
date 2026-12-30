//! FspVolumeCreate parameter decoding and release-build normalization.
use crate::{
    status::*,
    wire::{get, put},
};
pub const V0: usize = 456;
pub const CURRENT: usize = 504;
const DOUBLE_BUFFER: u32 = 1 << 12;
const REQUIRE_READY: u32 = 1 << 28;

#[repr(C, align(8))]
pub struct Params([u8; CURRENT]);

impl Params {
    /// Input starts immediately after the control device's VolumeParams= prefix.
    pub fn decode(encoded: &[u16], network: bool) -> Result<Self, Status> {
        if encoded.len() < V0 {
            return Err(INVALID_PARAMETER);
        }
        let mut p = Self([0; CURRENT]);
        for (dest, &word) in p.0.iter_mut().zip(encoded) {
            if word & 0xff00 != 0xf000 {
                return Err(INVALID_PARAMETER);
            }
            *dest = word as u8;
        }
        let version = u16::from_le_bytes(get(&p.0, 0)) as usize;
        if version != 0 && version != encoded.len() {
            return Err(INVALID_PARAMETER);
        }
        for (offset, default) in [(2, 512u16), (4, 1), (6, 255)] {
            if get::<2>(&p.0, offset) == [0; 2] {
                put(&mut p.0, offset, &default.to_le_bytes());
            }
        }
        match p.word(20) {
            0 => p.set(20, 86_400_000),
            1000..=10000 => {}
            _ => p.set(20, 1000),
        }
        if !matches!(p.word(24), 142 | 60_000..=600_000) {
            p.set(24, 300_000);
        }
        if !(100..=1000).contains(&p.word(28)) {
            p.set(28, 1000);
        }
        let valid = p.word(456);
        for i in 0..5 {
            if version <= V0 || valid & (1 << i) == 0 {
                p.set(460 + i * 4, p.word(32));
            }
        }
        p.set(456, valid | 31);
        p.set(36, p.word(36) | DOUBLE_BUFFER | REQUIRE_READY);
        if network {
            let prefix = &mut p.0[40..424];
            prefix[382..].fill(0);
            let mut end = prefix
                .as_chunks::<2>()
                .0
                .iter()
                .position(|v| *v == [0, 0])
                .ok_or(INVALID_PARAMETER)?
                * 2;
            while end != 0 && prefix[end - 2..end] == [92, 0] {
                end -= 2;
            }
            prefix[end..end + 2].fill(0);
            if end < 8
                || prefix[..2] != [92, 0]
                || prefix[2..4] == [92, 0]
                || !prefix[2..end].as_chunks::<2>().0.contains(&[92, 0])
            {
                return Err(INVALID_PARAMETER);
            }
        }
        p.0[454..456].fill(0);
        Ok(p)
    }

    fn word(&self, offset: usize) -> u32 {
        u32::from_le_bytes(get(&self.0, offset))
    }
    fn set(&mut self, offset: usize, value: u32) {
        put(&mut self.0, offset, &value.to_le_bytes());
    }
    pub fn bytes(&self) -> &[u8; CURRENT] {
        &self.0
    }
    pub fn timeout_ms(&self) -> u32 {
        self.word(24)
    }
    pub fn capacity(&self) -> u32 {
        self.word(28)
    }
}
