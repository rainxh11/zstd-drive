# Ordered implementation backlog

Each milestone is independently reviewable. Names below describe responsibilities, not mandatory new crates.

| ID | Implement | Exit evidence |
|---|---|---|
| M0 | Inventory current format, adapters and deployed volumes. Capture unchanged CPU baseline. | Compatibility matrix, golden files, trace and exact test commands |
| M1 | Decode Raw, Zstd and Zero with strict bounds and independent frame tests. Keep existing writer until compatibility is proven. | Old and new fixtures verified offline without GPU libraries |
| M2 | Add CPU encoder, chunk heat tracking, fixed-level control and policy counters. | All policy rows exercised, differential writes pass |
| M3 | Add generation-safe cache, pinned reads, atomic replacement, truncate barriers and deferred reclamation using existing transaction primitives. | Race and restart suite passes with acceleration disabled |
| M4 | Introduce idle recompression behind a switch. Start with +3, then test optional +5. | Stale work never wins, savings exceed allocation threshold, bounded write amplification |
| M5 | Introduce backend interface and fake completion queue. Simulate timeouts, incorrect bytes, reordered completion and cancellation. | All failures recover or return explicit errors, no dangling memory |
| M6 | Add DirectStorage probe and offline batch benchmark. Start with memory-sourced compressed frames, then test file sourcing. | Verified output, execution path evidence, measured readback and CPU comparison |
| M7 | Prototype the separate D3D12 shader backend behind a build flag. | Correct independent CPU comparison or documented unsupported profile |
| M8 | Integrate validated backends with WinFsp in shadow mode, then enable measured routing for qualified workloads. | End-to-end test suite, rollback and decision report |
| M9 | Package CPU build, optional runtime components and diagnostics. | Clean host-process restart, mount and export without optional components, reproducible build manifest |

## M0 inventory sheet

Record the existing version, header redundancy, byte order, extent units, tail convention, on-disk encoding tags, checksum coverage, compression library and version, maximum chunk size, sparse allocation granularity and overflow checks. Trace create, read, overwrite, append, truncate, delete, flush, replay and offline check. Identify the exact point a replacement becomes durable. Determine whether volume handles permit a second read handle and whether buffered writes are coherent with another reader.

Capture a tiny golden volume and separate multi-chunk file with holes, one partially filled tail and compressed and raw ranges. Store externally computed content hashes. Test mounting a copy using the current release. Record baseline p50/p99 callback timings, physical allocation, metadata overhead and CPU time before any refactor.

## Proposed integration boundaries

- Codec functions accept bounded byte slices and decoded length. They never perform filesystem I/O.
- The policy returns a level and reason. Unit tests supply a synthetic monotonic clock and queue pressure.
- The store returns an owned read lease and a compare-and-publish operation. Every backend consumes the same logical descriptor.
- The dispatcher owns cancellation, credits and completions. Only the filesystem completes WinFsp requests.
- A maintenance worker submits ordinary transactional replacements at low priority. It never edits live metadata independently.
- Diagnostics expose active backend, requested backend, fallback reasons, measured queue and readback costs and compression savings. Keep filenames and file contents out of traces by default.

Suggested controls to integrate into existing commands: backend off, shadow or auto. Force a named backend only in diagnostics. Add fixed compression level, maintenance pause, CPU-only verification and a machine-readable capability report. Do not silently override existing user settings.
