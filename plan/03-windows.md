# WinFsp adapter contract

Implement FileSystemContext using the locked Rust binding. Validate flags and status conventions against its source and the upstream sample. Use a disk-style local mount with a distinct filesystem name. Report only tested capabilities. FileContext holds stable node identity, granted access, open state and directory cursor. Never resolve an existing handle by its original path.

| Callback area | Required behavior | Windows test |
|---|---|---|
| get_security_by_name, get_security | Resolve existing object and report attributes and required descriptor size. Apply fixed owner-only policy | Small buffer retry, another user denied |
| open, create, overwrite | Resolve parent and leaf separately. Honor disposition, file vs directory and read-only attributes. Overwrite preserves object identity | CREATE_NEW collision, OPEN_EXISTING missing parent, overwrite live handle |
| get_file_info, set_basic_info | Stable index, logical EOF, rounded Windows allocation, attributes and time sentinels | GetFileInformationByHandle, change only mtime |
| read, write | Respect offset, write_to_eof and constrained_io. Constrained writes cannot extend EOF. Resolve concurrent append serially | Two appenders, EOF read, mapped tail |
| set_file_size | Separate allocation requests from EOF. Shrinking allocation below EOF truncates. Larger allocation must not expose data | SetEndOfFile, preallocation, re-extension |
| read_directory, get_dir_info_by_name | Use ordered keys and resume after marker, respect buffer limits and binding wildcard rules | Thousands of mixed-case names, tiny buffers, concurrent rename |
| rename | Atomic replacement when allowed, case-only rename, no directory cycles | Editor temp-save, Git lockfile rename, sharing violation |
| set_delete, cleanup, close | Validate delete before cleanup. Respect cancellation. Unlink at appropriate cleanup, retain context through close | Delete-on-close, nonempty directory, open target |
| flush | Handle file and volume scope. Wait for preceding commits, surface storage errors | FlushFileBuffers followed by process kill |
| get_volume_info | Report conservative free space, quota and label | Simulated low host space and quota exhaustion |

## Decisions to validate

- Use Windows ordinal case-insensitive behavior with preserved spelling. Prototype a pinned uppercase table, compare against Windows ordinal comparisons for Latin, Arabic, Turkish I, supplementary characters and combining marks. Do not normalize Unicode. Reject ambiguous names if comparison cannot be reproduced reliably. Test long paths, reserved components and trailing dots. Reject unsupported alternate streams explicitly.
- Keep the host container, WAL, SHM, lock and control pipe under a restricted owner ACL. Validate the mounting SID. Enforce access via WinFsp security descriptors and test with a second local account. Reject unsupported custom ACLs and set_security changes. Do not advertise persistent ACL support. Keep the mount private to the intended session. This is single-user storage.
- Verify which share modes, range locks and mapping checks WinFsp enforces. Test conflicting CreateFileW flags, LockFileEx, CreateFileMappingW, FlushViewOfFile plus FlushFileBuffers and a running executable under replacement. Gate build-tree use on observed results. Do not implement a second conflicting lock manager.
- Track allocation separately in runtime if supported. Never promise physical reservation from compressed size. Reject unsupported reservation guarantees. Expose actual host consumption via stats. Disable hard links, junctions, symbolic links, named streams, EAs, USN and other unimplemented features. Include explicit negative tests.
- Map missing leaf to STATUS_OBJECT_NAME_NOT_FOUND, missing ancestor to STATUS_OBJECT_PATH_NOT_FOUND, duplicate to STATUS_OBJECT_NAME_COLLISION, quota or host exhaustion to STATUS_DISK_FULL, permission failure to STATUS_ACCESS_DENIED and invalid payload to STATUS_DATA_ERROR. Verify Win32 mappings. Separate busy, cancellation and I/O failures. Never panic through FFI.
- Cleanup and close cannot reliably report late failures. Persist mutations in error-returning callbacks where possible. If cleanup unlink fails, latch the error, stop accepting writes, log the node ID and require inspection. Test failure after delete approval. Do not claim successful durable deletion on that path.

Run applicable upstream winfsp-tests cases and archive the exact pass, skip and failure list with reasons. Repeat using Explorer, PowerShell, Git checkout/status, Cargo, rustc, linker and a text editor. A passing copy test alone does not qualify a development volume.
