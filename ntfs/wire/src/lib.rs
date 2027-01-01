#![no_std]

pub const TAG: u32 = 0x5a44;
pub const GUID: [u8; 16] = [
    0x28, 0x1d, 0x9f, 0x89, 0x09, 0xc0, 0xad, 0x47, 0x95, 0x24, 0xf1, 0x24, 0xe8, 0x26, 0xd8, 0x7a,
];
pub const PORT: &str = r"\ZstdDriveBlocks03";
pub const VIEW_NAME: &str = r"Global\ZstdDrive.Stats.03";
pub const CONFIGURE: u32 = 1;
pub const SCAN: u32 = 2;
pub const RESTORE: u32 = 3;
pub const PACK_FIXTURE: u32 = 4;
pub const DISABLE: u32 = 5;
pub const MAX_CONFIG: usize = 256 * 1024;
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Counters {
    pub cache: CacheStats,
    pub reads: u64,
    pub output: u64,
    pub read_ticks: u64,
    pub writes: u64,
    pub changed: u64,
    pub active: u64,
    pub packed: u64,
    pub recalled: u64,
    pub input: u64,
    pub stored: u64,
    pub pack_ticks: u64,
    pub hints: u64,
    pub errors: u64,
    pub last_status: u64,
    pub task: u64,
    pub policy_id: u64,
    pub heartbeat: u64,
    // Count native data-write requests, including unpublished frames, separately
    // from logical caller bytes and successful compression totals.
    pub file_write_bytes: u64,
    pub rejected_files: u64,
    pub scans_finished: u64,
    pub deferred: u64,
    pub retry_attempts: u64,
    pub retry_dropped: u64,
}
pub const VIEW_BYTES: usize = 4096;
const _: () = assert!(8 + core::mem::size_of::<Counters>() <= VIEW_BYTES);
pub const MAX_NAME: usize = 16384;
pub const PAYLOAD_BYTES: usize = 56;
pub const INDEX_MAGIC: [u8; 8] = *b"ZDBLOCK1";
pub const BLOCK: usize = 65536;
pub const MAX_IO: usize = 4 * BLOCK;
pub const LIMIT: u64 = 1 << 30;
pub const READ: u32 = 1;
pub const WRITE: u32 = 2;
pub const RESIZE: u32 = 3;
pub const APPEND: u64 = u64::MAX;
pub const ALLOCATION: u32 = 5;

pub const DEFAULT_CACHE_MIB: u32 = 512;
pub const MAX_CACHE_MIB: u32 = 4096;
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
