# ZDrive sparse container v2

This is the active storage specification. It supersedes the original v1 schema, journal and storage instructions. ZDrive runs as a foreground user process on the Windows host. It creates one binary file on local NTFS and exposes a private WinFsp session drive by default. A manual mount can request a system-wide letter through Windows Mount Manager. It requires no virtual machine, disk attachment, disk initialization or extra partition.

## Capacity and allocation

Set the drive capacity when creating it. For example, `zdrive create C:\Volumes\Scratch\work.zdrive --quota 100GiB` makes Windows see a 100 GiB drive. Choose a private owner-only backing directory. Use `zdrive stats Z: --json` while mounted.

| Field | Meaning |
| --- | --- |
| quota | Fixed logical capacity reported by WinFsp |
| logical | Sum of file lengths including sparse holes and unlinked files still in use |
| allocated | Actual host allocation from FileStandardInfo on the container |
| available | Remaining logical capacity limited by conservative host headroom |
| host_free | Free bytes on the underlying filesystem before the safety margin |

Only the logical capacity is set up front. A new drive uses space for its header, roots and index. Zero chunks need no payload. Each nonzero chunk uses an independent Zstd frame or raw bytes if compression would save less than 128 bytes. Blocks are packed into 512-byte-aligned extents. The backing file grows on demand and reuses free extents before extending its end. The mounted capacity stays fixed. Its free-space reading can be much smaller than the capacity when the host has little space left.

A replacement, truncation or final close after unlink retires old extents. After the replacement root is durable, the allocator merges neighbors and releases complete 64 KiB ranges through NTFS sparse controls. A free tail can shorten the backing file. Explorer **Size on disk** measures reclaimed space. Explorer **Size** can stay high while a later live block exists. Small gaps remain reusable and mixed blocks can keep a full allocation unit alive. Reclamation does not securely erase bytes. Copying a sparse file with an unaware tool can temporarily expand it. A validated writable mount restores sparseness and clears unreachable ranges.

The default logical quota is 2 GiB. For normal writes, leave 1 GiB free on the backing disk, plus 128 MiB for rewriting the index and 8 MiB for a transaction. Explorer and the app show the smaller of the unused logical quota and the estimated space for whole uncompressed chunks. The estimate allows 512 bytes of metadata per chunk. When writing, we check the encoded batch before committing it. Compressible data can therefore leave more room for subsequent writes. Bulk benchmarks and exports use a separate safety margin.

Free space on the backing drive if writes fail. Increasing the logical quota alone cannot create physical storage. To use a newer host with an existing format 2 container, unmount it, exit the old app, update and reopen it. No conversion is needed.

### Offline shrink

Shrink takes the mount lock, verifies the owner and UUID, and requires a clean volume. It verifies the chunks before moving anything. For a fragmented file, it copies the live encoded chunks to a disjoint range, reads them back and publishes a new index. Only then can it release the old ranges and pack the verified data back at the front. Each pass uses the normal durable root switch. An interruption can leave a longer sparse file. Preserve a copy, run a full check and retry shrink on a healthy volume.

Budget temporary space for the live compressed payload rounded up per chunk to 512 bytes, about 139 MiB for metadata and transaction headroom, and the 1 GiB host reserve. The completed file still includes headers, alignment padding and an index. Shrinking preserves the UUID, logical quota and chunk encoding. It cannot guarantee a reduction in allocated bytes.

## File layout and commit order

The on-disk types and discriminants are defined in `crates/zd-store/src/disk.rs` and `lib.rs`. Postcard encodes the binary records. Changing a field order, enum order, codec or case rule requires explicit version handling. The golden fixture is stored as hexadecimal text in fixtures/v2.hex.

| Offset | Contents |
| --- | --- |
| 0 | Immutable 4 KiB header with volume UUID, geometry, compression level, owner SID and case rule |
| 4096, 8192 | Alternating 4 KiB roots with even and odd generations, clean bit, last node ID and checksummed index link |
| 12288 through 65535 | Reserved |
| 65536 onward | Data extents and hash-linked index records |

Each page starts with the six ASCII bytes `ZDRIVE`, a zero byte and version byte 2, then a little-endian 32-bit body length, encoded body, zero padding, and a 32-byte BLAKE3 checksum over the preceding 4064 bytes. Each index link records an offset, length and BLAKE3 digest. Chunk digests bind plaintext to volume UUID, file ID and chunk index. These checks detect accidental damage. They provide no protection against someone rewriting the file and its checksums.

1. The sole writer stages metadata edits and compressed payloads. Reads and writes run through the same bounded queue so a reader never races range reuse.
2. Write new payloads and index records outside all live extents. Synchronize the file.
3. Publish the next root into the alternating slot and synchronize again.
4. Apply the committed edits to the in-memory index. Retire superseded ranges. Truncate free tails and issue sparse zero-range requests only for free units.
5. On clean shutdown consolidate the index and publish the clean root. Reopen checks both page digests and consecutive generations, validates the current chain, reconstructs the allocator and rejects overlapping or out-of-bounds extents. An unclean writable mount also checks all live payloads before modifying the file.

Index records represent node replacement, removal, range truncation or chunk replacement. Consolidation writes a snapshot in batches of up to 8192 edits and then any pending changes. Large cuts and periodic consolidation keep obsolete records from pinning free storage. A record is limited to 32 MiB and the active chain to 128 MiB and 4096 records. Consolidation reserves 32 MiB for new edits. The decoded index uses additional RAM. A high quota does not guarantee that a workload with many small objects will fit. Large-scale performance and memory remain subject to qualification.

## Optional Windows metadata

The header begins with `ZDRIVE`, a required feature byte and version byte 2. Feature byte 0 preserves the original v2 encoding. Byte 1 requires a Windows metadata record for every live node, including the root and any pending orphan. Only the immutable header uses this flag. Earlier readers reject the new header before replay. Root pages retain their original encoding.

An appended edit variant stores the node ID, a self-relative security descriptor and an optional relative symlink target. Creation, mutation and final removal use the same durable root switch as file writes. Replay validates the record and namespace. Shrink and checkpoint include these records, with a limit of 384 edits per snapshot batch on extended volumes to bound the serialized size. The private NTFS backing file and control channel keep their separate owner-only permissions.

## Recovery rules

After an error keep the original intact. Run `zdrive check <closed-volume> --full` and extract with `zdrive export <closed-volume> <new-directory>`. A failed commit can have an uncertain result. The host blocks further mutations after a publication error. A damaged root or index fails closed because retired extents may have already been reused. There is no automatic fallback to an old root, repair, or silent format conversion. Process termination tests do not establish power-loss durability.

V1 containers are incompatible. Keep any v1 files and companion files together and use a matching v1 recovery executable to export into a new NTFS directory. Verify the output before copying it into a separately created v2 drive. The v2 tools never upgrade, erase or reformat a v1 volume. The old fixture remains solely for an unchanged-file rejection test.
