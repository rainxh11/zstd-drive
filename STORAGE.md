# ZDrive sparse container v2

This is the active storage specification. It supersedes the original v1 schema, journal and storage instructions. ZDrive runs as a foreground user process on the Windows host. It creates one binary file on local NTFS and exposes a private WinFsp session drive. It requires no virtual machine, disk attachment, disk initialization or extra partition.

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

The default logical quota is 2 GiB. Each mutation checks the backing volume reserve of at least 10 GiB or 5 percent, whichever is larger, plus operation headroom. Data and index updates need temporary space even on a nearly full drive. Free host space before retrying. There is no automatic growth beyond the selected capacity.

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

## Recovery rules

After an error keep the original intact. Run `zdrive check <closed-volume> --full` and extract with `zdrive export <closed-volume> <new-directory>`. A failed commit can have an uncertain result. The host blocks further mutations after a publication error. A damaged root or index fails closed because retired extents may have already been reused. There is no automatic fallback to an old root, repair, or silent format conversion. Process termination tests do not establish power-loss durability.

V1 containers are incompatible. Keep any v1 files and companion files together and use a matching v1 recovery executable to export into a new NTFS directory. Verify the output before copying it into a separately created v2 drive. The v2 tools never upgrade, erase or reformat a v1 volume. The old fixture remains solely for an unchanged-file rejection test.
