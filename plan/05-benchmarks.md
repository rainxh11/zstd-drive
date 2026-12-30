# Performance decision plan

Use the same local SSD and Windows power plan. Record CPU, RAM, free space, toolchain, antivirus settings, runtime versions and exact dataset hashes. On a 32 GiB system keep the initial extra process memory budget below 512 MiB. Measure working set and private bytes separately. Use synthetic data or public fixtures only.

## Controls

1. Plain NTFS and separately native compressed NTFS on equivalent copies.
2. WinFsp passthrough sample over NTFS to estimate dispatch overhead.
3. ZDrive raw mode with the same schema, checksums and durability.
4. ZDrive Zstd 3 at 64 KiB. Compare to direct engine replay to isolate callback overhead.

Apply 07-host-scratch.md budgets first. Scale datasets to fit, log actual size and mark larger cases pending. Run one warm-up and at least five timed repetitions per condition in randomized order. Report median and range across runs and p50/p95/p99 across individual operations. Report first access to a fresh fixture separately from warm runs. Label OS cache state uncontrolled. Do not reboot or purge the host cache. Restore identical initial state between mutating trials. Verify bytes outside the timed section.

| Dataset | Exercise | Main signals |
|---|---|---|
| 100k files then 1M then 5M, mixed 0–32 KiB, flat and sharded | Create, stat, enumerate, rename, remove | Files/s, metadata bytes/file, tail latency |
| Frozen Rust workspace with pre-fetched dependencies | git status, cargo check --offline, clean build, touch one leaf and rebuild | Wall time, CPU, mapping failures |
| 8 GiB repeated text, random bytes and compressed archives separately | Sequential copy, 4 KiB random updates at queue depths 1 and 8 | MiB/s, CPU, host bytes written |
| Mixed concurrent readers and writer | Enumerate during copy and checkpoint, cancel one client | Stall duration, memory, log size |
| Synthetic imaging patterns and compressed equivalents | Import, random range reads, verified export | Space saved and read latency |

Keep toolchain and benchmark logs on C:. Test source and target separately by moving CARGO_TARGET_DIR only in the second build series. Record fallback behavior for hard links. Measure initialized logical bytes separately from sparse EOF. Count allocated host bytes for main file plus sidecars at peak and after close. Calculate savings as 1 minus candidate allocation divided by matching NTFS allocation. Calculate write amplification as measured host write bytes divided by application write bytes. Leave undefined for zero denominators.

## Proposed go/no-go criteria

No data loss or semantic failure is acceptable. For scratch use require clean repeat builds, correct output and successful cleanup under concurrency. Compare savings on a representative scratch corpus against an initial 20% target. For optional read-heavy source storage aim for at least 25% space saved and warm git status within 1.5x plain NTFS. For active development aim for incremental builds within 1.2x NTFS. Keep build outputs on NTFS if they fail. These are decision targets, not predictions.

Change one variable per trial. Sweep 16, 64, 128 and 256 KiB chunks, then levels 1, 3 and 6, then cache size and worker count. Retest winners on an unseen project. Discard improvements inside run-to-run noise. Keep a CSV with commit, dataset, condition, seed, repetition, elapsed_ms, cpu_ms, p99_us, peak_private_bytes, host_allocated_bytes, host_write_bytes, wal_peak_bytes and verification result.

If passthrough alone misses the latency target, inspect callback counts and metadata caching before changing storage. If raw mode loses time on sync, test bounded group commit. If tiny files dominate, test inline payloads. If WAL traffic dominates large files, prototype append-only payload segments with SQLite pointers. Flush new segments before publishing references, pin readers before reclaiming old segments and repeat all recovery tests. Do not change the primary format without measured benefit.
