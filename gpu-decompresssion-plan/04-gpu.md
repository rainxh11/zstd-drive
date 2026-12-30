# Optional decompression backends

## Qualification before integration

Start with hardware acceleration off. CPU decoding is the reference. Explicitly load optional components only after startup. Record Windows build, adapter LUID, model, driver, SDK, runtime, shader build hash and device capabilities. Probe the actual selected adapter. The target Radeon RX 7900 GRE may have a different path from another GPU. Do not assume GPU execution from DX12 support.

1. Pin the stable Microsoft.Direct3D.DirectStorage 1.4 package and inspect the shipped header, release notes, samples and validation layer. Record the actual Zstd format identifier and supported queue, source and destination combinations. Use the SDK's decompression-support query for the queue where exposed. Log returned flags. Confirm GPU work with a trace such as PIX. Classify unverified and runtime CPU fallback separately.
2. Produce a compatibility table per backend and runtime. Record supported frame form, decompressed size, window, block layout, content size, checksum, dictionary use, memory alignment, maximum request size and staging budget. Mark unknown fields unqualified. Do not transplant GDeflate restrictions or invent Zstd limits. Test both sides of each documented bound. Keep unsupported but valid data CPU-readable.
3. Generate positive fixtures with all six requested levels, raw-like blocks within Zstd, repeated bytes, mixed literals, multiple blocks, odd lengths and partial tails. Start with the existing chunk size. Test 16, 64, 128 and 256 KiB plus 1 MiB in the offline harness. Never resize an existing volume to fit a backend.
4. Compare output byte-for-byte to a fresh CPU decoder. Keep damaged or untrusted frames away from GPU dispatch. Use bounded CPU validation and existing integrity checks. If the current format cannot establish payload integrity before dispatch, restrict experiments to validated fixtures or CPU-validated immutable generations until a safe preflight exists.

## DirectStorage 1.4 path

Start with owned compressed memory and a supported GPU buffer destination. This isolates decoder cost. Then separately qualify a file-backed queue using the actual sparse host container, exact committed offset and compressed length. Hold the generation lease until I/O completes. Never submit the mounted WinFsp path as its own backing file. Check file sharing, alignment, sparse regions, buffered write visibility, fragmentation and concurrent mutation. If a second handle cannot safely see current data, keep the existing engine read and submit from memory or fall back to CPU. No assumption of bypass I/O or zero-copy.

Batch independent frames into distinct output slices. Do not concatenate frames into one request. Bound descriptor counts and staging allocations by queried limits. Check queue errors and completion status. Order the GPU copy after successful decompression, apply required resource states and queue synchronization, then copy to a readback resource. Wait for its fence before reading mapped bytes. Validate lengths and checksums, then copy only the requested range to owned RAM. Include the final WinFsp copy in measurements. A direct system-memory destination is a separate CPU/control experiment unless actual GPU execution is demonstrated.

## Independent DirectX 12 compute path

Pin the Microsoft reference shader source and audit its build and redistribution terms. Reproduce its sample with known frames before porting. Prefer a small optional Windows module with generated bindings or a narrow C ABI if existing Rust bindings lack 1.4 symbols. Keep all resource ownership on one side of that boundary.

Use reusable upload, default and readback resources with fence-tracked slots. Mirror the reference shader's required preprocessing, tables, constants, dispatch dimensions and barriers. Validate descriptor bounds, frame offsets, output capacity and shader status. Never launch unvalidated inputs simply because the CPU accepts them. Compare per-batch upload, dispatch, synchronization and readback times with DirectStorage and native CPU. If the shader cannot support the profile, report the limitation and leave it disabled.

## Routing and failure state machine

- Resolve RAM hits, holes and Raw first. Coalesce concurrent misses by generation. For Zstd choose CPU for small, urgent, fragmented or ineligible reads. A cache miss must progress even with no GPU worker available.
- Begin GPU experiments with at least 16 frames AND 4 MiB decoded bytes already queued. Cap collection delay at 100 microseconds. Never delay an isolated read waiting for the threshold. At 64 KiB that byte threshold requires 64 full chunks. Avoid speculative decoding of unrelated files.
- Predict CPU time from matched size bins and queue depth. GPU time includes queue delay, source I/O, upload, dispatch, fence, readback, integrity and final copy. Route only in measured winning bins. Revert to CPU under contention. Calibrate per adapter and driver, invalidate on version changes.
- Shadow mode returns the CPU result and compares the independent GPU result asynchronously under strict memory limits. Never publish shadow bytes. In live mode verify before publishing. On mismatch disable that backend immediately, retry the same pinned bytes on CPU and emit a diagnostic. If CPU validation fails too, return data error, never zeros.
- On timeout or device removal use independent CPU output storage. Keep in-flight resources and extent leases until completion or confirmed safe teardown. Cap quarantined bytes, disable further submissions and prevent double completion with a single atomic winner. Cancellation suppresses delivery without premature buffer reuse. Never force a system driver reset.
- Test mount, read, verify, unmount and restart with GPU DLLs absent. Do not silently count an unsupported path as passing GPU qualification.
