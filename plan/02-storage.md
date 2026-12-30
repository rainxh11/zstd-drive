# Volume format v1

## Bootstrap

Use bundled SQLite via rusqlite as a candidate. Confirm STRICT table support, active maintenance fixes and WAL behavior in the locked build. Create in a private local NTFS directory. Refuse existing targets. Set page size before creating tables, initially 4096. Enable WAL and confirm the returned mode. Set synchronous=FULL and foreign_keys=ON per connection. Disable extension loading. Use one writer and a small read-only pool with short transactions. Keep process ownership until all connections close.

During format insert volume row and root directory ID 1 in the same transaction as the schema, before its COMMIT. Use random volume UUID, binary owner SID, fixed case mapping identifier, UTC FILETIME ticks and generation 1. Root has no parent entry. No ID reuse for committed nodes. Store little-endian UTF-16 display names and big-endian uppercase UTF-16 units for ordered lookup keys. Version the exact mapping and keep it stable across OS upgrades. Reject unsupported mapping versions.

## Byte layout

Fixed logical chunks of C bytes per volume. Start C at 65536. Each stored chunk contains exactly C decoded bytes including zero padding beyond EOF. Require plain_len=C in the engine. Absence means all zeroes. Codec 0 stores raw bytes, 1 stores one independent Zstd frame at level 3 without dictionary. Store raw if compression saves less than 128 bytes. Omit all-zero chunks. Compute a 32-byte BLAKE3 digest of UUID, file ID, index and decoded bytes with unsigned 64-bit little-endian numeric fields. This checks accidental corruption. It does not authenticate data or detect a completely missing row.

A one-byte file still costs a compression operation over C bytes. Measure this explicitly before introducing inline small files. Changing the level affects future replacements. Changing C requires export into a new volume.

## Range algorithms

- Read within one database snapshot. For positive length at or beyond EOF report the WinFsp EOF status. Otherwise clamp length to EOF. Calculate first and last indexes with checked arithmetic. Query only intersecting rows, zero-fill gaps, enforce codec and size bounds before decoding, cap output and decoder window, verify digest and copy only requested slices. Never turn a decode or SQL error into a hole.
- Write under the serialized writer. Resolve append against current EOF inside the transaction. Validate offset plus length against signed 64-bit storage limits and quota. For each partial chunk decode old bytes or zero-initialize. Skip old reads for full replacement. Apply bytes, encode and upsert or delete. Update EOF, timestamps and generation with the chunks. Return actual count only after commit. Zero-length writes do nothing. One callback is the atomic unit, a large application write can span callbacks.
- Example with C=65536, offset 64512, length 4096. Replace 1024 bytes of chunk 0 and 3072 of chunk 1. If old EOF was 65000, new EOF is 68608. A later truncate to 65000 removes chunk 1 and clears chunk 0 from 65000 onward. Re-extending must return zeros there.
- Grow by updating EOF alone. Shrink by dropping chunks at or beyond ceil(new EOF/C) and clearing the remaining tail in one transaction. Check at zero and exact multiples. Logical quota counts file EOF including orphans. Recompute on mount and apply deltas only after commit. Host free space is a separate bound.
- Rename changes directory entries inside one transaction. Reject cycles by walking destination ancestors. A replaced target becomes an orphan until final release. A failed operation rolls back everything. Reclaim large orphans in bounded batches after they are unreachable and unreferenced.

## Concurrency

Begin with a bounded command queue, one writer and 4 readers. Copy owned input before handing work to another thread. Limit in-flight bytes separately from task count. Serialize handle registration and final orphan decisions with namespace mutations. Pin node lifetime across I/O. Never hold a handle-table mutex while waiting for SQL, WinFsp or workers. Drain accepted mutations before completing a flush barrier. Reads started after a successful mutation must observe it. Keep enumerations from pinning WAL snapshots across callbacks.

After profiling, try grouping independent writes for up to 1 ms or 1 MiB. Preserve operation order and flush boundaries. Reply only after durable commit. Abort the whole batch on storage failure and return errors to every affected caller. If adding a decompressed cache, key by volume, node, generation and index. Read generation in the same snapshot. Start at 128 MiB and bypass sequential scans. Count SQLite caches, queued buffers and codec workers in memory measurements.
