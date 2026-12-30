# Host-only test and benchmark protocol

Use Windows 11 x64 directly. Target Ryzen 5 5600G, 32 GB, Samsung 990 Pro and RX 7900 GRE where available. Record actual hardware and negotiated links. Keep the daily scratch drive separate. Create a unique private NTFS test directory with a random run ID, a new fixture volume and a free letter. Store the supervisor, reference hashes and logs outside the mount. Validate run ID, volume ID, child process handle and canonical paths before destructive actions. Stop on conflicts or unexpected reparse points. Never terminate by process name.

Start with a 2 GiB logical test cap. Reserve the larger of 10 GiB or 5% of host capacity plus worst-case run and recovery space. Scale down datasets when necessary. Simulate full storage through a test-only allocator or backing I/O failpoint. Bound GPU memory independently. Do not change global TEMP, Cargo configuration, driver settings or Defender settings.

## Correctness gates

Run cases.csv as a starting matrix. For each supported combination, record seed, expected result, actual result, evidence and status. Compare randomized operations with an independent byte-array model and supported Win32 semantics on NTFS. Use externally computed manifests. Run 100 seeded mount-child terminations across commit stages. Verify previously flushed immutable sentinels and allow only valid committed prefixes for operations in flight. Keep failed fixtures and logs. This tests process crashes, not physical power loss.

GPU qualification requires zero mismatches on every eligible case, including at least 10,000 randomized valid frames per enabled backend across all levels. Verify the actual execution path. No corrupt output, unbounded resource growth, lost flush, duplicate completion, stale cache or unexpected mount dependency is acceptable. A skipped GPU test is pending. CPU release may proceed with GPU disabled.

## Measurements

1. Compare ordinary NTFS, unchanged .zdrive release, new fixed +1 CPU, adaptive CPU with maintenance disabled, then maintenance +3 and optional +5. Keep chunk size, integrity settings, durability and CPU worker count fixed when comparing decoders.
2. Replay identical compressed frames through single CPU, parallel CPU, runtime CPU fallback, verified DirectStorage GPU and independent compute. Separate memory and file sources. Test batches of 1, 4, 16, 64 and 256 frames within memory limits. Test both full and partial consumption. Measure useful bytes returned, not only total decoded bytes.
3. Run interactive 4 KiB reads, mixed overwrite and truncate, large sequential extraction, 100k small files, clean and incremental offline Cargo builds and a concurrent build plus sequential read. Scope CARGO_TARGET_DIR to a test child. Verify test outputs and hashes of deterministic fixtures. Track compiler wall time and CPU availability.
4. Record cold application cache and warm runs separately. Host cache is uncontrolled. Randomize run order, warm up once, then run at least five repetitions per condition. Report median, spread, p50/p95/p99 latency per operation and worst stalls. Measure CPU time, GPU engine usage, readback bytes, private memory, cache hits, actual allocated NTFS bytes and host writes. Sparse file apparent size is not physical usage.
5. Proposed GPU promotion gate per workload bin: at least 15% useful throughput improvement OR 20% lower CPU time with throughput within 5% of parallel CPU. Require p99 regression under 5%, no material build slowdown and repeatability on held-out traces. Reject gains within run variance. Disable unqualified bins.
6. Tune one variable per experiment: batch threshold, wait bound, CPU workers, cache budget, then idle policy. Retain only measured improvements. Document negative results. Choose CPU-only if readback eliminates the benefit.

## Rollback drill

Pause maintenance, stop GPU admissions, drain or safely retire outstanding work and switch to CPU. Remount the same closed fixture with the CPU-only binary. Verify all bytes, then overwrite, truncate, flush and remount. No conversion should be required when changing backend. If wire format changes were unavoidable, retain the original and use the explicit migration rollback from 02-format.md.
