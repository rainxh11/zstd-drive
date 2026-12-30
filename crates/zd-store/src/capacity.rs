//! Capacity for normal sparse volumes, independent of bulk test/export budgets.
use super::{Batch, Full, Result, Store, disk::INDEX_LIMIT};
use std::path::Path;

// The index and replacement blocks coexist with the last committed root until
// publication. Keep room for a complete index rewrite and bounded transaction
// overhead, independent of the size of the host disk or the logical quota.
const HOST_RESERVE: u64 = 1 << 30;
const WRITE_HEADROOM: u64 = INDEX_LIMIT as u64 + (8 << 20);
const CHUNK_METADATA: u64 = 512;

pub struct VolumeSpace {
    pub host_free: u64,
    pub available: u64,
}

impl Store {
    pub fn volume_space(&self, used: u64) -> Result<VolumeSpace> {
        let host_free = fs2::available_space(&self.path)?;
        Ok(VolumeSpace {
            host_free,
            available: available(host_free, self.volume.quota, used, self.volume.chunk as u64),
        })
    }
}

fn available(free: u64, quota: u64, used: u64, chunk: u64) -> u64 {
    // Explorer checks the entire copy before our encoder sees it. Estimate a
    // sequential incompressible copy, never assume a historical compression
    // ratio, and count the final partial chunk against the physical budget.
    let budget = free.saturating_sub(HOST_RESERVE + WRITE_HEADROOM);
    let raw_chunks = budget / (chunk + CHUNK_METADATA);
    quota.saturating_sub(used).min(raw_chunks * chunk)
}

/// Lower-level allocation check, also used while spending index headroom.
pub fn require_volume_space(path: &Path, estimate: u64) -> Result<()> {
    if fs2::available_space(path)?.saturating_sub(HOST_RESERVE) < estimate {
        return Err(Full);
    }
    Ok(())
}

impl Batch {
    fn space_required(&self) -> u64 {
        // A metadata-only operation (notably unlink and final close) can still
        // proceed inside the write margin, even at zero advertised capacity.
        if self.writes.is_empty() {
            return INDEX_LIMIT as u64 + (1 << 20);
        }
        self.writes
            .iter()
            .fold(WRITE_HEADROOM, |total, (_, _, block)| {
                let payload = block
                    .as_ref()
                    .map_or(0, |b| b.payload.len().next_multiple_of(512));
                total.saturating_add(CHUNK_METADATA + payload as u64)
            })
    }

    pub fn check_space(&self, path: &Path) -> Result<()> {
        require_volume_space(path, self.space_required())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NodeId;

    #[test]
    fn large_quota_on_partially_full_host() {
        // A 1,000 GiB logical drive used to report just 152 MiB on this host.
        let free = 39_589_801_984;
        let quota = 1_000 << 30;
        let bytes = available(free, quota, 0, 65536);
        assert!(bytes > 35 << 30 && bytes < free - HOST_RESERVE);
        assert_eq!(available(free, quota, quota - 7, 65536), 7);
        assert_eq!(available(free, quota, quota, 65536), 0);
        assert_eq!(available(free, quota, quota + 1, 65536), 0);
        assert_eq!(available(u64::MAX, quota, 0, 65536), quota);
    }

    #[test]
    fn raw_admission_matches_advertised_capacity() {
        for chunk in [16384, 65536, 131072, 262144] {
            let address = zd_codec::Address {
                uuid: &[1; 16],
                file: 2,
                index: 0,
                size: chunk,
            };
            let bytes = vec![123; chunk];
            let batch_size = |level| {
                let mut batch = Batch::default();
                batch.write(NodeId(2), 0, address.encode(&bytes, level).unwrap());
                batch.space_required()
            };
            let raw = batch_size(0);
            assert_eq!(batch_size(3), WRITE_HEADROOM + CHUNK_METADATA + 512);
            let free = HOST_RESERVE + raw;
            let estimate = |n| available(n, 1 << 40, 0, chunk as u64);
            assert_eq!(estimate(free), chunk as u64);
            assert_eq!(estimate(free - 1), 0);
            assert_eq!(estimate(0), 0);
            let mut hole = Batch::default();
            hole.write(NodeId(2), 0, None);
            assert_eq!(hole.space_required(), WRITE_HEADROOM + CHUNK_METADATA);
            assert!(Batch::default().space_required() < WRITE_HEADROOM);
        }
    }
}
