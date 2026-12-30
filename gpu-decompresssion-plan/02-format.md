# Sparse container and correctness contract

~~~rust
#[repr(u8)]
pub enum ChunkEncoding {
    Raw  = 0,
    Zstd = 1,
    Zero = 2,
}
~~~

These are the requested logical tags. Match the existing wire format through explicit conversions. Never reinterpret persisted Rust layouts. Reject unknown tags. If old tags conflict, use a versioned mapping or an explicit offline conversion into a new file. Keep source untouched, compare exported hashes and test rollback. Never auto-upgrade on mount.

## Representation invariants

| Encoding | Stored bytes | Check |
|---|---|---|
| Raw | Exact decoded data according to the existing tail convention | Stored length equals expected decoded length |
| Zstd | Exactly one complete independent standard frame | Validate frame bounds, expected output, dictionary policy and checksum |
| Zero | No payload extent | Synthesize zeros within EOF, no read or GPU dispatch |

Use the existing sparse-map absence convention if implicit holes already exist. Zero can be an in-memory representation. Unexpected missing metadata cannot silently become a hole. Preserve a distinction between an I/O error and a verified empty mapping. NTFS sparseness alone does not identify logical holes.

For new Zstd frames enable content size, use no prefix references, external dictionary or cross-chunk state, and reset reused encoder parameters between jobs. Use a CPU frame parser to inspect frame size and content size. Reject trailing and concatenated data, malformed headers, impossible lengths and windows exceeding bounded decoder limits. Treat an absent dictionary ID as insufficient proof of independence. Test standalone decode with a fresh context. Preserve valid legacy frames on a bounded CPU compatibility path. A valid CPU frame can still be ineligible for GPU use.

Compute expected decoded size from trusted logical metadata. Validate checked offset plus length against container size and allocated payload ranges, excluding metadata. Never allocate from a frame header alone. Validate decoded bytes with the existing end-to-end integrity mechanism before cache publication. If absent, plan a versioned integrity field with coverage for logical identity and data before enabling live GPU reads. Protect metadata and extent mappings separately.

## Mutation protocol

1. Capture node identity, file epoch, logical chunk index, content generation, mapping revision and EOF. Pin the input extent. Existing equivalent transaction IDs are sufficient.
2. For partial writes merge into verified bytes. Zero-fill gaps. For full overwrites avoid unnecessary reads. Resolve append under the file's serialization mechanism. Honor constrained writes without extending EOF.
3. Encode off-lock. Reserve a new extent only if needed. Write exact payload bytes and obey the existing durable-data-before-mapping ordering. Never overwrite a pinned payload.
4. Under commit serialization compare the captured mapping and file epoch. Rebase a conflicting foreground partial write and retry within a bound. Discard stale maintenance output. Commit mapping, generation, timestamps and EOF together as applicable. Preserve the existing flush contract.
5. Release replaced extents only after no committed recovery root or active lease can reference them. Reclaim only fully free aligned regions. Never punch through adjacent live bytes. An aborted reservation must remain reclaimable by recovery.

Truncate invalidates pending tail jobs and clears bytes beyond the new EOF before later extension. Delete and ID reuse must not revive stale completions. Use cache keys containing volume instance, file identity, chunk and generation. A completion may satisfy its valid pinned snapshot but cannot populate a newer generation. Serialize flush against preceding accepted writes. Ordinary recompression must preserve logical bytes, EOF and user-visible timestamps.

Example with 64 KiB chunks: writing 4096 bytes at 64512 updates 1024 bytes in chunk 0 and 3072 in chunk 1. Truncate to 65000 then grow to 68608. Bytes 65000 through 68607 must all be zero, including after crash recovery.
