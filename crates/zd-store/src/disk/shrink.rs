//! Offline packing under the same exclusive byte-range lock as the mount host.
//! Both moves use the normal durable root switch. No live extent is a destination.
use super::*;

impl Store {
    pub fn shrink(
        path: &Path,
        owner: &[u8],
        expected: Uuid,
        mut progress: impl FnMut(u8),
    ) -> Result<()> {
        let mut store = Self::open(path, Some(owner))?;
        if expected != store.volume.uuid {
            return Err(Invalid);
        }
        if !store.volume.clean {
            return Err(StoreError::Latched);
        }
        progress(0);
        let count = store.db.chunks.len().max(1);
        let mut last = 0;
        let mut advance = |stage: usize, done: usize| {
            let pct = ((stage * count + done) * 99 / (3 * count)) as u8;
            if pct > last {
                last = pct;
                progress(pct);
            }
        };
        let report = store.check_progress(true, |done| advance(0, done))?;
        if report.orphans != 0 {
            return Err(StoreError::Latched);
        }
        store.begin_mount()?;
        if !store.disk.arena.holes.is_empty() {
            let payload: u64 = store
                .db
                .chunks
                .values()
                .map(|b| (b.extent.len as u64).next_multiple_of(512))
                .sum();
            // Reserve a disjoint window for both snapshots, including record padding.
            // The gap before the staging window is sparse, not a physical reservation.
            let bound = START + payload + INDEX_LIMIT as u64 + MAX_CHAIN as u64 * 512;
            let scratch = store.disk.arena.end.max(bound).next_multiple_of(START);
            let staged = store
                .disk
                .arena
                .holes
                .get(&START)
                .is_some_and(|&end| end >= bound);
            if !staged {
                require_volume_space(path, bound + (8 << 20))?;
                store.pack_at(scratch, |done| advance(1, done))?;
                // The staging root is now durable. Punch only its unused prefix.
                store.disk.restore_sparse(&mut store.db)?;
            }
            require_volume_space(path, bound + (8 << 20))?;
            store.pack_at(START, |done| advance(2, done))?;
        }
        store.flush()?;
        progress(100);
        Ok(())
    }

    // The caller consumes the store on any failure. Until publication the old
    // descriptors on disk are authoritative, even after moving the in-memory ones.
    fn pack_at(&mut self, start: u64, mut done: impl FnMut(usize)) -> Result<()> {
        let mut packed = Disk::new(true);
        packed.generation = self.disk.generation;
        packed.arena.end = start;
        // Do not expose the prefix to the first-fit allocator until the
        // replacement root is durable. It still contains the current volume.
        let f = self.db.file.get_mut().map_err(|_| bad())?;
        let mut remaining = 0;
        for (index, block) in self.db.chunks.values_mut().enumerate() {
            let size = (block.extent.len as u64).next_multiple_of(512);
            if size > remaining {
                remaining = 8 << 20;
                require_volume_space(&self.path, remaining)?;
            }
            remaining -= size;
            let bytes = read_bytes(f, block.extent, self.volume.chunk)?;
            block.extent = packed.append(f, &bytes)?;
            if read_bytes(f, block.extent, self.volume.chunk)? != bytes {
                return Err(Corrupt("packed payload did not verify".into()));
            }
            done(index + 1);
        }
        let last = self.db.last;
        packed.publish(
            &mut self.db,
            Batch::default(),
            last,
            true,
            &self.path,
            &Hooks::default(),
        )?;
        if start > START {
            packed.arena.holes.insert(START, start);
        }
        self.disk = packed;
        Ok(())
    }
}
