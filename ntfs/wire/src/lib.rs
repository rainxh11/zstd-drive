#![no_std]

pub const TAG: u32 = 0x5a44;
pub const GUID: [u8; 16] = [
    0x28, 0x1d, 0x9f, 0x89, 0x09, 0xc0, 0xad, 0x47, 0x95, 0x24, 0xf1, 0x24, 0xe8, 0x26, 0xd8, 0x7a,
];
pub const PORT: &str = r"\ZstdDriveBlocks02";
pub const MAX_NAME: usize = 16384;
pub const PAYLOAD_BYTES: usize = 56;
pub const INDEX_MAGIC: [u8; 8] = *b"ZDBLOCK1";
pub const BLOCK: usize = 65536;
pub const MAX_IO: usize = 4 * BLOCK;
pub const LIMIT: u64 = 1 << 30;
pub const HEADER: usize = 56;
pub const RESPONSE: usize = 16;
pub const DIRTY: u32 = 0;
pub const READ: u32 = 1;
pub const WRITE: u32 = 2;
pub const RESIZE: u32 = 3;
pub const APPEND: u64 = u64::MAX;

// Fixed little-endian header. A UTF-16 name and optional write data follow.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Request {
    pub op: u32,
    pub count: u32,
    pub offset: u64,
    pub id: [u8; 32],
    pub namesize: u32,
    pub reserved: u32,
}
const _: () = assert!(core::mem::size_of::<Request>() == HEADER);
pub const MAX_PACKET: usize = HEADER + MAX_NAME * 2 + MAX_IO;
pub const CLOSE: u32 = 4;
pub const ALLOCATION: u32 = 5;

pub const DEFAULT_CACHE_MIB: u32 = 512;
pub const MAX_CACHE_MIB: u32 = 4096;
pub const CACHE_QUERY: u32 = 0x5a444301;
pub const CACHE_CONFIG: u32 = 0x5a444302;
pub const CACHE_CLEAR: u32 = 0x5a444303;
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CacheStats {
    pub limit: u64,
    pub resident: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub invalidations: u64,
    pub rejected: u64,
    pub bypass: u64,
    pub hit_bytes: u64,
}
pub mod cache;
