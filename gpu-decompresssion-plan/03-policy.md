# Compression policy and maintenance

Use the signed libzstd level convention. In particular, -1 means fast mode and +1 is the ordinary foreground default. Compression level is a writer choice. Never require it to decode. Keep policy and per-chunk heat disposable across restarts.

## Foreground decision order

1. An all-zero logical chunk always becomes Zero, even in fixed-level tests.
2. A fixed diagnostic level bypasses classification. Otherwise evaluate the following table top to bottom. Count modifications to the same logical chunk, not consecutive appends to new chunks.
3. Encode once using the chosen level. If encoded storage including representation overhead fails the savings test, store Raw. Record the reason. Never convert a codec failure or corrupt read into a successful write of unrelated bytes.

| First matching condition | Level | Initial rule |
|---|---:|---|
| Extremely frequent overwrites | -5 | At least 8 modifications in 2 seconds, leave after 5 seconds quiet |
| Temporary data | -3 | Explicit temporary attribute or configured scratch subtree |
| Rust compilation intermediates | -1 | Configured Cargo target roots, including custom target directories |
| Normal compression | 3 | Explicit density-oriented directory policy |
| General writes | 1 | Everything else |

Use bounded rolling counters keyed by stable file identity and chunk. Eviction resets classification only. Cache path policy on open, refresh on rename and apply Windows component-aware matching. Never classify all .tmp or .obj files as incompressible. Avoid persistent metadata writes for heat. Begin with 2 encoder workers, reusable contexts and no nested codec threading. Bound pending bytes and apply backpressure before copying large requests.

Initial Raw rule: require savings of at least max(128 bytes, 2% of raw length rounded up) and a lower effective allocation cost. Account for packed records if present. Do not round each record to a sector when the container packs multiple payloads in one allocation. Compare against the actual allocator. Count all-zero, raw, attempted and successful compressed writes separately.

## Maintenance

- Candidate at 300 seconds without logical writes. Skip deleted, busy, short-lived temporary and already well-compressed chunks. The default pass targets +3. Use +5 only if explicitly enabled after 1800 seconds of inactivity. Do not reset logical idle time on recompression.
- Track attempted level per content generation in a bounded queue. Avoid requeueing the worker's own replacement. Forgetting history after restart should cause at most bounded extra work. Never scan the whole drive synchronously at mount.
- Begin with one worker and a token bucket of 16 MiB/s decoded input. Pause on queued foreground writes, low host space, excessive CPU pressure or rising p99 latency. Recheck pressure before committing. Reserve temporary replacement bytes before starting.
- Decode and validate, re-encode, then independently decode the candidate and compare bytes. Require at least 10% additional physical savings and actual allocator savings. Publish with the generation and mapping checks in 02-format.md. Keep the old extent on any error. Report stale jobs, bytes reclaimed and total extra host writes.
- Disable maintenance for a workload if it spends more time rewriting soon-deleted data than the space budget justifies. Compare no maintenance, +3 only and +3 plus +5 on identical recorded traces.

Example: one Cargo chunk starts at -1. At its eighth overwrite in two seconds it switches to -5. An idle job later snapshots revision 42. If a foreground write publishes revision 43 before the job finishes, its candidate is discarded, even if smaller.
