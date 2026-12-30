# 50LAB ZDrive | Windows 11 implementation plan

Build a Rust executable that mounts D:\Volumes\dev.zdrive as Z:\ using WinFsp. Applications see ordinary files. Windows continues to manage the underlying NTFS partition. Only data written to Z: participates. Existing files must be copied in. A second machine needs the application and WinFsp to mount the container. An offline extraction command must work without mounting.

**First deliverable** — mount a fresh disposable volume, use PowerShell to write a repeated pattern, overwrite 4 KiB across a chunk boundary, rename, flush, unmount, remount and compare bytes. Show the physical space used including the log. Demonstrate a graceful write failure under simulated storage exhaustion.

**Host-only scratch drive.** Build, mount, test and benchmark directly on the existing Windows 11 machine. One local NTFS folder and a free drive letter suffice. Paths shown are examples. The volume persists across normal unmounts and restarts. Disposable describes the data, never the correctness standard. No routine backups or automatic erasure. See [host workflow](07-host-scratch.md).

**Primary workloads** — generated intermediates, transient extraction trees and rebuildable Cargo targets. Qualify write-heavy workloads from the start. Enable real builds after mapping, replacement and recovery tests pass. Exclude boot, page files, active databases, live VHDX, WSL distro disks, cloud sync folders, network shares and the sole copy of any study.

## Reading order

1. [Milestones](01-roadmap.md) assigns implementation work and exit tests.
2. [Storage](02-storage.md) defines the format and transaction rules. [schema.sql](schema.sql) is an executable design fixture.
3. [Windows](03-windows.md) maps callbacks to behavior.
4. [Recovery](04-recovery.md) defines failure handling and operator workflows.
5. [Experiments](05-benchmarks.md) decides whether to keep this engine.
6. [Dependencies](06-references.md) lists upstream API references and release checks.

AGENTS.md is the coding handoff. All CLI commands and thresholds are proposals. No driver, binary or performance result is included.

## Why start here

One SQLite database holds both the namespace and independently compressed byte ranges. This makes rename, truncate and chunk replacement transactional without designing a journal. WAL adds temporary files and writes some data twice. A single writer can bottleneck tiny operations. Measure both costs early. A clean, closed volume should travel as one file after successful checkpoint and close. Use verified export for transfer.

Windows sees a custom filesystem. NTFS-specific utilities and applications may reject it. WinFsp provides the kernel component. The Rust service runs in user mode.
