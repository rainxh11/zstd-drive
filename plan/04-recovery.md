# Durability and operations

## Mount lifecycle

1. Validate canonical local path, ownership and private parent directory. Reject recursive backing paths, reparse redirection and unsupported hosts. Acquire an exclusive OS lock associated with the backing file identity. Prevent other mounts, rename and maintenance races. Test alternate paths and two launchers racing.
2. Open without create. Let SQLite recover with original sidecars present. Validate schema, volume ID, owner and version. On unclean state run quick_check, foreign_key_check and namespace validation before writes. Refuse normal mount on errors. Preserve evidence before repair.
3. Commit clean=0 before exposing the drive. After confirming prior handles cannot exist, reclaim only validated orphan rows. On shutdown reject new opens, allow pending flush and cleanup, drain, stop dispatcher and join workers. Refuse ordinary unmount with active files. Mark clean only after successful drain. Checkpoint TRUNCATE, check for busy and errors, close all connections and release locks. A clean flag alone never proves a portable backup.
4. Keep FULL synchronization for the durability baseline. A successful user write may still be buffered by Windows before reaching the host. Test the explicit application flush boundary separately. Document the observed process-crash guarantees. Host power loss and kernel crashes remain untested.

## Mandatory verification

Offline check walks from root, validates directory parents, uniqueness, cycles, reachability, orphan state, name keys, sizes, chunk indexes and lengths. Full mode checks all payloads and SQLite integrity. Report errors by node and index. No automatic destructive repair. A missing chunk is indistinguishable from a hole in v1. Use an external manifest for verified backups.

## Optional transfer tools

Daily scratch use requires no migration, backup or restore cycle.

Before migration inventory streams, links, reparse points, ACL requirements, names and size. Fail closed for unsupported semantics. Quiesce source, copy into a fresh volume, flush, remount, compare relative paths, sizes and independent content hashes. Keep original until restore has passed. Export only into a new empty directory with path containment and no reparse traversal. Reject collisions and invalid components. Produce a manifest of skipped or damaged objects. Never overwrite a healthy source.

For backup stop writers and cleanly close before copying. Never copy the main file alone while live or discard a WAL. After a crash preserve the entire directory together while stopped and perform recovery on a duplicate. Verify backup by reopening in a fresh process on the same host, running full check and comparing exported bytes. Offline compaction builds a fresh volume from verified export, retains the previous version and switches configuration only after comparison.

## Failure campaign

Run an independent supervisor on the Windows host. Keep deterministic seeds and acknowledged flush records on NTFS outside the fixture. Follow 07-host-scratch.md. Inject faults before and after chunk writes, EOF update, rename, commit, checkpoint and close. Include disk-full during log growth, injected access denial, invalid frame, checksum mismatch and forced process termination. Inject SQLite VFS failures on the fixture only. Apply the host free-space rules in 07-host-scratch.md. Never rely on the estimate alone.

Require 100 seeded mount-process kills per release candidate and a separate deterministic I/O fault suite. Record pass counts per injection point. These tests do not establish physical power-loss durability. Verify a flushed immutable sentinel after every restart. For concurrent workloads compare against valid committed prefixes, allowing later unacknowledged transactions to survive. Never accept half a rename, resurrected truncated bytes, malformed namespace, missing acknowledged sentinel or silent corruption. Freeze on first failure and preserve the container, sidecars, seed and event sequence.

Track WAL bytes, oldest reader age, checkpoint progress, free host bytes and queue depth. Try passive checkpoints after 64 MiB. At 512 MiB investigate pinned readers, throttle writers and bound enumeration lifetimes. Stop writes before consuming reserve. Allow safe reads and export. Deleting files can require extra journal space. Document freeing space on the host first.
