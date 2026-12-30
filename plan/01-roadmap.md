# Delivery sequence

## 0 | Prove the Windows boundary

Use the existing Windows 11 x64 host and an ordinary user-owned NTFS directory. Follow 07-host-scratch.md for isolation and limits. Install MSVC build tools, Windows SDK, stable Rust and WinFsp with developer files. Build the upstream memory filesystem sample and a Rust host exposing one read-only file. Test runtime discovery, missing DLL errors, mount collision and clean teardown. Pin working versions. Determine distribution licensing before investing in a proprietary installer.

Exit when Explorer, Get-Content and a second process can read identical contents, another Windows account is denied and a failed mount leaves no stale drive.

## 1 | Build a portable engine

Create a Cargo workspace with these responsibilities.

| Package | Owns | First test |
|---|---|---|
| zd-codec | Raw and Zstd chunks, exact lengths and checksums | Random round trips and damaged frames |
| zd-store | SQLite schema, transactions, readers, offline check | Rollback at each injected error |
| zd-core | Object IDs, handles, namespace, ranges, quotas | Differential operation sequences against a memory model |
| zd-windows | WinFsp, UTF-16, security, status conversion | Read-only mount then writable fixture |
| zd-cli | Lifecycle, stats, export and maintenance | Offline extraction with WinFsp absent |
| zd-tests | Win32 harness, crash supervisor, workload runner | Reproducible JSON results |

Keep WinFsp dependencies out of the offline executable using separate build targets if needed. Define typed NodeId, HandleId, ByteRange and StoreError. Implement format, inspect, create, lookup, list, read, write, truncate, rename, unlink and check in that order. Inject the clock and a fault hook. Reopen a fixture in another process after each operation.

## 2 | Ship a narrow vertical slice locally

Implement the proposed CLI. Require nonexisting destination on create, a free letter and exclusive process ownership at mount. Start in foreground. Keep logs and control endpoints outside the volume.

    zdrive create D:\Volumes\dev.zdrive --quota 100GiB --chunk 64KiB --level 3
    zdrive mount D:\Volumes\dev.zdrive --drive Z:
    zdrive stats Z: --json
    zdrive unmount Z:
    zdrive check D:\Volumes\dev.zdrive --full
    zdrive export D:\Volumes\dev.zdrive E:\Recovered

Complete README smoke test. Repeat on incompressible data, a zero-byte file and a 5 GiB sparse file with sentinels. Capture callback counts and baseline performance before adding caches.

## 3 | Make Windows behavior reliable

Implement the matrix in 03-windows.md. Add owner isolation, collision handling, open-handle lifetimes, safe replacement and flush barriers. Run workloads unelevated. Use a separate access token for denial tests. Reserve elevation for prerequisites that require it. Record unsupported capabilities in CLI help and a machine-readable feature report.

## 4 | Qualify recovery

Build the supervisor and run 04-recovery.md. Reopen the crashed fixture using a fresh process on this host, verify the manifest and repeat the scratch workflow. Require this milestone before daily use. Move migration and backup tooling to optional work.

## 5 | Optimize under measurement

Use 05-benchmarks.md. Start with single writer and no custom cache. Only introduce parallel compression, group commits or caching if traces justify them. Retain a switch to reproduce the baseline.

## 6 | Package the daily scratch workflow

Keep foreground CLI mounting as the default. Optionally use a per-user launcher with a restricted control pipe, explicit mount list and opt-in login startup. Show clean shutdown progress. Detect missing runtime and unsupported volume version. Test install, upgrade, rollback and removal. Uninstall must leave all containers untouched. Ship a recovery binary, release notes and exact compatibility matrix.

## Later work

Evaluate snapshots by verified offline backup first. Consider immutable shared chunks and reference tracking for instant snapshots only after garbage-collection crash tests exist. For deduplication, verify content byte-for-byte before sharing. Never mutate shared data in place. Add a GUI after the CLI stabilizes. Keep encryption, multi-user sharing and kernel driver development outside v1.
