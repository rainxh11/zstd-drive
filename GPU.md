# Decoder and host evidence

I report the graphics adapter at family level in this document and the published qualification JSON. Timings are unchanged. Earlier build IDs refer to local development builds.

## M0 • release 189b1e8, source ledger 1ef6ad2

Windows 11 Pro x64 26300, WinFsp 2.2.26323, Radeon RX 7900 series 32.0.32029.2010.
Run scripts/gpu-baseline.ps1 on a free Z drive with PowerShell 7. Run
4e2fcbaa-0bdd-4b0b-addf-99c5a93437d8 (seed 231) wrote a repeated chunk, hole,
random chunk and 17-byte tail. SHA256 679E7FF8D5FC2DC3F8AFC6D501523D4192D6532D80C212D6573D15DC564EC4B4
matched after restart. Both offline full checks passed. Private fixture retained under
LOCALAPPDATA/ZDriveTests/runs. The portable golden pair lives under fixtures.
101 synchronous reads (101 callbacks), first 2673.8 µs, warm p50 303.4 µs,
p99 442.4 µs including syscall, host CPU 31.25 ms including write and flush.
196608 allocated bytes, including 65536 reserved header region. NTFS cache uncontrolled.

* crates/zd-store/src/{lib,disk,check}.rs — Store::format/open, Index::load,
  Disk::publish, offline check. See STORAGE.md for wire fields. V1 rejected, v2
  preserved. Little endian, 4 KiB header and two root slots, checksummed Postcard
  edits, 512-byte payload rounding, 64 KiB reclaim. Sparse absence means Zero,
  0 raw and 1 single Zstd frame, full zero-padded final chunk. acquire shares
  read/write and locks a byte outside supported addresses. Another handle is
  possible but visibility through bypass I/O during mutation is unproven.
* crates/zd-codec/src/lib.rs — Address::{encode,decode}, zstd-sys 2.2.1
  (Zstd 1.6.0), up to 256 KiB, BLAKE3 over volume/file/index/plain bytes.
  No compressed digest. Never submit unchecked payloads.
* crates/zd-core/src/{lib,ranges,writer}.rs — Engine::create, write/apply_write
  (including append), checked ByteRange, read, truncate, unlink/collect, flush.
  WriterQueue serializes callbacks. Engine::change reserves space and commits
  payload and log before durable root sync, then applies changes and reclaims.
* crates/zd-windows/src/adapter.rs — Fs::{read,write,flush}, State::stats.
  No prior device dispatch, cache, heat, idle jobs or throughput counters.
  Reproduction gaps include signed compression and explicit window bounds,
  absence of an execution probe, and lack of mounted read/write byte totals.
  No user volumes inspected or modified.

## Build and run

Use the x64 MSVC desktop and Windows SDK. This build used VS 17.14.37, SDK 10.0.26100.0, Rust 1.99.1 for the host, Rust 1.100.0 for the desktop and root Cargo.lock SHA256 A0DD78EF7B06B403DF9B9796968A9A6897B0FC3C78752B00A116BC613E654C01.
Run these commands in PowerShell 7 at the project root. The build directories are local to this shell.

~~~powershell
$base = (New-Item -ItemType Directory "$env:LOCALAPPDATA\zdrive-build-$([guid]::NewGuid())").FullName
$env:CARGO_TARGET_DIR = "$base\cargo"
$bin = "$base\cargo\release"
. ./scripts/dev.ps1
cargo build --workspace --release --all-features --locked
./scripts/gpu.ps1 -Bin $bin -Base $base -DirectStorage -Compute
Push-Location desktop
$env:CARGO_TARGET_DIR = "$base\ui"
cargo build --release --locked
Pop-Location
./scripts/package.ps1 -Bin $bin -Gui "$base\ui\release\ZstdDrive.exe" -Gpu
& "$bin\zdrive.exe" drives
& "$bin\zdrive.exe" benchmark --drive C:
~~~

The default Cargo build has both backend features off. Choose directstorage or compute individually with --features, or both with --all-features. The optional GPU directory contains the workers. The compute worker uses the MSVC runtime and Microsoft's experimental reference shader. Startup, recovery and CPU mounts require none of these files. Remove the GPU folder with the app and all hosts closed for CPU-only operation.

The GUI and the CLI both create a private, randomly named fixture on the selected fixed local NTFS letter. The app never benchmarks a user volume. C and D can share a disk. The separate unbuffered test uses aligned, verified reads of the stored file prefix. Device caching is still possible. Decoder numbers include byte comparison, pipe transfer where applicable and warm OS cache reads. File-source trials hold the closed sparse file against writes and deletion and submit actual committed extents. CPU validation occurs before dispatch. The timed phase reuses that reference and compares every output. The benchmark excludes the WinFsp callback. It does not predict sustained cold disk transfer rates.

## M1 through M4 • e238f4b and fa80bbc

* No conversion. A hole has no mapping. Raw has exactly a full logical chunk. Zstd has standard magic, a bounded window, one complete frame with known size, no external dictionary and the original address-bound digest. Independent decode tests cover -5, -3, -1, +1, +3, +5, trailing bytes, window excess and unknown encodings. Minimum storage savings are 2%, 128 bytes and one packed sector.
* Existing levels stay in force. Use zdrive mount PATH --drive Y: --adaptive for the +1 policy. Relative --scratch-root, --cargo-root and --dense-root can repeat. Heat overrides classification at 8 changes per 2 seconds with 5 seconds quiet to exit. --fixed-level -1 or --raw bypass classification. Paired full chunks use the foreground context and one additional bounded worker. Partial writes keep serialization. The 128 MiB FIFO holds only validated generations. An immutable owned snapshot survives delete and eviction. Offline check and partial writes always reload storage.
* --maintenance 3 allows rewriting after 300 idle seconds. --maintenance 5 adds the 1800-second deep pass. The default is 0. One job at a time runs outside writer ownership after quiet I/O. Admission is capped at one chunk per 20 ms, below 16 MiB/s at all supported geometries. Validate both decodes before comparing UUID, generation, mapping and payload. Count sector savings separately from NTFS allocation. Roll back by remounting without maintenance. The policy tests cover stale work, the saving threshold and preservation of timestamps, generation and EOF. Long-running churn, system-wide CPU-pressure and latency-based suspension remain unqualified.

## M5 through M9 • fa80bbc, 037017c and 764539e

The mount accepts --gpu off, --gpu shadow and --gpu auto. Auto presently has zero promoted bins. Both opt-in modes compare eligible misses with DirectStorage asynchronously. There is no wait to gather requests. Batches need at least 16 frames and 4 MiB and are bounded at 256 frames or 8 MiB. One active and one queued batch use independent owned data. The host never hands callback pointers to a worker. A private child handles all device resources. The supervisor times out initialization after 15 seconds and work after 10 seconds. A failed comparison retires the queue. Cancellation suppresses further diagnostics. The sole caller always completes from CPU bytes. Use zdrive stats Y: --json to inspect requests, active backend, flags, comparisons, timings, fallback, cache and policy counters.

DirectStorage 1.4.0 SHA256 0838E7F71B14ACFBD1AC7ECC5E943F6C95E4F4E679E8A67F8FF6E7C102414321 uses CreateQueue1, Zstd format 2, 32 MiB staging, buffered files and GPU buffer destinations. GetCompressionSupport returned 0x1a on both queues. Forced CPU returned 0x04. The independent compute worker builds Microsoft/DirectStorage revision 1a68f632f0c88cb69d393b02343d0f5bddc932a7 with DXC 1.8.2505.32. The upstream demo first accepted a known frame. Only the upstream demo project references the older SDK. The independent worker uses D3D12 directly with DWORD-padded inputs, per-frame offsets, shader status checks, barriers supplied by the reference stages, fence waits and readback. DirectStorage is the only mounted comparison backend. The compute shader remains an offline experiment.

Tested on the Ryzen 5 5600G and RX 7900 series above. Memory sweeps include 16, 64, 128, 256 KiB, 1 MiB and 65519 bytes. Container trials use 64 KiB. Unsupported windows, dictionary use and other untested frame profiles have no live qualification. The 16 MiB staging cap per worker request and 256-frame limit are application bounds. No hardware limit is inferred. The script scripts/gpu-qualify.ps1 records Windows GPU Engine samples by worker PID and LUID. Both DirectStorage test workers showed compute activity. The CPU control showed only graphics and copy work. The independent shader executed on a direct queue. These counters corroborate runtime flags and do not identify every dispatch. No PIX trace was collected.
## Decision and reproducibility

Run scripts/gpu-matrix.ps1 -Base $base with the GPU components built and Z free. Use scripts/gpu-qualify.ps1 -Bin $bin -Root $base for the extended run. The default .zdrive fixture is 16 MiB logical, 256 chunks. The opt-in extended fixture is 640 MiB, 10,240 randomized full chunks with a fixed seed of 231, all six levels and a 2 GiB logical quota. Both reserve worst-case temporary space in addition to max(10 GiB, 5% of host capacity). There is no change to volume geometry.

The release qualification run 13926243-7f8b-46de-9c7c-3b3910ae1edd returned zero mismatches. See results/gpu-qualification.json for batch counts 1, 4, 16, 64 and 256, frame profiles and timings. See results/gpu-engines.csv for the process counters. Full 16 MiB groups reached 2079 MiB/s on two CPU workers, 1635 on one, 1247 on DirectStorage file, 848 on DirectStorage memory, 711 on reference compute and 936 on forced runtime CPU. Parallel CPU p99 was 13.38 ms and DirectStorage file p99 was 15.97 ms. Even the fastest GPU candidate missed both throughput and latency gates before adding WinFsp. There are no live routing entries. The per-drive warm tests in results/gpu-drives.csv used separate five-run fixtures after one warm-up.

| Host | Physical disk | Direct stored MiB/s | CPU ×2 logical MiB/s | DirectStorage file logical MiB/s | Compute logical MiB/s |
|---|---|---:|---:|---:|---:|
| C | 2 Samsung 990 PRO | 2726 | 2352 | 1253 | 741 |
| D | 2 Samsung 990 PRO | 2654 | 2520 | 1280 | 754 |
| F | 1 WDC WD40EJRX | 505 | 2178 | 1184 | 691 |
| G | 0 WDC WD40NPZZ | 398 | 2522 | 1254 | 753 |

Direct stored rates cover only a few MiB. The disk controller can cache those bytes. Never infer sustained media throughput or promotion from them. This session left GPU off by default. To stop comparing while mounted, choose Off for that volume. Turning off the global default affects inheriting volumes only. Disable an explicit override separately. No conversion is required.

### Regression record

* Cargo fmt, strict clippy and workspace tests passed for the root and desktop. The four release feature builds reported 2, 5, 3 and 6 supported trials respectively for CPU, DirectStorage, compute and both. Full-feature tools copied without the optional directory reported missing runtime, mounted on CPU, wrote, checked and exported (20db42f0-7463-446e-b3c1-11db06a9efcf). Rollback run 49f49f46-8152-4df1-9fd7-710a5e1f8ead read through a verified shadow batch, remounted with CPU only, truncated, flushed and rechecked.
* scripts/gpu-baseline.ps1 -Level 1 against the new binaries matched the baseline hash. Warm p50 was 178.3 µs, p99 237 µs, 46.875 ms process CPU. This small comparison also changes cache and write policy, so it cannot isolate decoder performance.
* Debug campaign kills (100), io (6), ranges (20) and publish (20) passed. These cover process interruption only. scripts/smoke, sparse, matrix, paths, mixed, scratch and upstream (42 external tests) passed. A first mixed run db893336-695b-41ad-95b6-719f5f01ee28 and a rollback drill a5b95caf-2709-4dac-9732-abb1275e7e16 saw a transient disconnected pipe (233). Both fixtures passed full check. The server now checks for pending bytes before reading and stats alone can retry on a closed pipe. Mixed and rollback reruns passed.
* desktop/managed.ps1 tested a live global toggle, volume override, reconnect, busy unmount and recovery. desktop/benchmark-test.ps1 -Bin $bin -Root $base -Drive Y: exercised isolated startup, graph and speed labels, an 8 MiB transfer, GPU disable, unmount, full check and a real benchmark through UI Automation. No system preferences or persistent mounts were changed.
* Pending release evidence includes long-duration thermal and churn testing, 100k small-file scaling, partial-consumption GPU timing, concurrent compiler and extraction traces, sustained CPU budgets, exact per-dispatch tracing, and held-out promotion tests. No physical power-loss, driver reset or deliberate disk exhaustion test was performed. Keep the reference shader experimental and retain independent copies.

### Portable verification

The Windows x64 archive zdrive-9ec73d8-x64.zip is 13,672,963 bytes, SHA256 45A762DC104E377E3A61868E4094767CADCAF83B746956BF99BF62C920AF7BF0. The package test against zdrive-189b1e8-x64.zip passed manifest checks, isolated startup, mounted A/B/A round-trip, recovery, export and uninstall under e5de2170-ccd1-4f86-8a9f-aa66ea31c737. The packaged app passed desktop/benchmark-test.ps1 with a disposable Y mount under ui-ce10a668-8a2c-4845-85a4-15d87eb76cc7.
