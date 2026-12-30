//! FILESYSTEM_STATISTICS and FAT_STATISTICS in 64-byte-aligned CPU slots.
use crate::status::*;
pub const BASE: usize = 56;
pub const SPECIFIC: usize = 36;
pub const SIZE: usize = (BASE + SPECIFIC).next_multiple_of(64);

#[derive(Clone)]
#[repr(C, align(64))]
pub struct Statistics([u8; SIZE]);

impl Default for Statistics {
    fn default() -> Self {
        let mut v = Self([0; SIZE]);
        v.0[..2].copy_from_slice(&2u16.to_le_bytes());
        v.0[2..4].copy_from_slice(&1u16.to_le_bytes());
        v.0[4..8].copy_from_slice(&(SIZE as u32).to_le_bytes());
        v
    }
}

#[derive(Clone, Copy)]
#[repr(usize)]
pub enum Counter {
    UserFileReads,
    UserFileReadBytes,
    UserDiskReads,
    UserFileWrites,
    UserFileWriteBytes,
    UserDiskWrites,
    MetaDataReads,
    MetaDataReadBytes,
    MetaDataDiskReads,
    MetaDataWrites,
    MetaDataWriteBytes,
    MetaDataDiskWrites,
    CreateHits,
    SuccessfulCreates,
    FailedCreates,
    NonCachedReads,
    NonCachedReadBytes,
    NonCachedWrites,
    NonCachedWriteBytes,
    NonCachedDiskReads,
    NonCachedDiskWrites,
}

impl Statistics {
    pub fn add(&mut self, counter: Counter, increment: u32) {
        let pos = 8 + 4 * (counter as usize);
        let data = self.0[pos..pos + 4].first_chunk_mut::<4>().unwrap();
        *data = u32::from_le_bytes(*data)
            .wrapping_add(increment)
            .to_le_bytes();
    }

    pub fn copy(slots: &[Self], output: Option<&mut [u8]>) -> (Status, usize) {
        let Some(buf) = output else {
            return (INVALID_PARAMETER, 0);
        };
        if buf.len() < BASE {
            return (BUFFER_TOO_SMALL, 0);
        }
        let mut written = 0;
        for (dest, src) in buf.chunks_mut(SIZE).zip(slots) {
            dest.copy_from_slice(&src.0[..dest.len()]);
            written += dest.len();
        }
        let status = if written < core::mem::size_of_val(slots) {
            BUFFER_OVERFLOW
        } else {
            SUCCESS
        };
        (status, written)
    }
}
