# ZstdDrive 0.4.1 · Windows x64 NTFS folder compression

The [0.4.1 release](https://github.com/rainxh11/zstd-drive/releases/tag/v0.4.1) includes the desktop controller and matching test-signed Rust minifilter. Use disposable data in an isolated test VM. Read the [upgrade and recovery instructions](ntfs/START-HERE.md) before replacing any driver.

- The minifilter scans folders, compresses blocks and services indexed reads and writes without a resident application.
- Incompressible files are rejected before a stream is created. Identical overwrites skip publication. Statistics use shared memory.
- Busy files retry individually with jittered exponential backoff up to an hour. Overview reports pending files, attempts and dropped retries.

The [Hyper-V workload](ntfs/VALIDATION.md) verified retry after unlock, idle writes, cache invalidation, restoration and recovery with the driver unloaded.

## Legacy ZDrive v2 storage · 0.2.1

Version 0.2.1 adds installation, startup and status checks for the Rust filesystem driver in Settings. The GPLv3 application and installer are unsigned. Windows must permit test-signed kernel code to mount drives. Keep backups and use scratch data only. The application includes a test-signed Rust filesystem driver and local WinFsp 2.2 DLL. No separate WinFsp installation is required. The service and display name are both ZstdDrive. The bundled runtime uses only the ZstdDrive service and private disk and network devices. With stock WinFsp running and ZstdDrive absent, the runtime correctly reported missing devices and service. Simultaneous live mounts have not been tested. Setup and desktop startup request elevation for a missing driver. Windows boot settings are never changed. See the [0.2.1 README](https://github.com/rainxh11/zstd-drive/blob/v0.2.1/README.md) for requirements and removal.

In earlier guest tests, the Rust image passed all five VHDX workloads on a guest. Both the Rust driver and stock WinFsp passed 239 of 240 compatibility cases. Both returned error 53 where one network timeout test expected 995. Docker and WSL remain unsupported. The table below includes historical measurements from the earlier stock driver.

For 0.2.0, I tested the packaged driver in the Windows 11 x64 guest with the Visual C++ runtime available. Secure Boot blocked the test signature with error 577 and the helper rolled back the installation. In test mode, repeat installation checks succeeded with stock WinFsp stopped. The bundled DLL handled the file test and two rounds of four 32 MiB VHDX writers with updates. All 16 files matched after final reattachment, and all five offline checks found zero orphaned chunks. Driver removal and restoration of the original boot settings and service passed. The desktop and installer use the same helper. I tested it from an elevated guest session.

| Area | Observed compatibility |
|---|---|
| Desktop | GPUI 0.3.0 on Windows 11. The tray controller manages separate host processes for selected drives and rechecks the process, volume, mount ID and mapping before acting. See DESKTOP.md for use and limitations. |
| Host | Windows 11 Pro build 26300, x64, medium integrity, local fixed NTFS |
| WinFsp | 2026 runtime 2.2.26323.ada6de1 with winfsp 0.13.3 and winfsp-sys 0.12.2 using 2.1 bindings |
| Format | Single NTFS sparse file, binary format v2, alternating checksummed roots, fixed ordinal mapping rtl-upcase-bmp-055db9b3192f5552 |
| Data | 16, 64, 128 or 256 KiB fixed chunks, levels 1–9, sparse holes, raw fallback |
| Windows operations | Read/write, case-preserved lookup, mapped writes, flush, rename, attribute and allocation changes including the indexing hint, delete, lock and share checks. See results/upstream-v2.txt for exact coverage |
| Shutdown | Checks mapping identity and waits for Explorer read-only root watches to close. Refuses active application handles. |
| Isolation | Current SID checks, restricted local pipe, session letter, direct anonymous-token denial. Separate interactive account pending |
| Workflows | Vim save, Explorer Shell copy, synthetic Git clone/restore/status, extraction, parallel offline builds, incremental rebuilds and cleanup with staged NTFS execution |
| Windows compatibility | On a disposable drive with Windows metadata and elevated Mount Manager, DOS and volume GUID paths resolved, a verified copy of where.exe ran, and file and directory symlinks resolved. A VM access grant survived shrink and remount and could be revoked. File IDs survived rename and remount. |
| Docker Desktop with WSL 2 | An expanding live VHDX caused a kernel crash with WinFsp 2026. Keep live disks on native NTFS. See [Docker recovery](README.md#docker-desktop-and-wsl-2) for failed moves. |
| Recovery | 100 process kills plus 20 range, concurrent and replacement cases, 20 publication and reclamation cases, six I/O faults, full checks and verified extraction |
| Go/no-go | No go for daily builds. The mounted target saved 58% of the NTFS allocation on a three-crate test. Median incremental time was 6.53 seconds versus 0.47 on NTFS. Mounted source Git status was 4.07× slower. |
| Failed | Direct executable launch and DOS and GUID final path resolution on the private session drive return error 1005. Also reproduced on the SDK MEMFS sample |
| Excluded | Hard links, open by file ID, sparse-file FSCTLs, named streams, junctions, absolute or upward symlinks, audit ACL changes, EAs, USN, physical reservation guarantees, multi-user sharing and automatic format migration |
| Unqualified | Daily scratch use, other OS/runtime combinations, boot or page files, live databases, VHDX, WSL, network and sync paths, power-loss durability and sole copies |

## Windows startup and package management

On a normal launch the desktop defaults to registering the quoted executable with `--startup` in the current user's Windows Run key. The app checks this setting at launch. Use **Settings → Start ZstdDrive with Windows** to opt out before removing or relocating the package. Configured drives can be auto-mounted each time the desktop starts. Settings live in `%USERPROFILE%\.zdrive\config.toml`. Startup tests used an isolated profile and a fake registry. A real Windows sign-in was not tested.

Extract the ZIP into a new user-owned application directory. Keep containers in separate directories. To upgrade, follow the driver removal steps in README.md before switching driver builds. Extract the new version alongside the previous one. Compare the manifests and check the closed volume with the new recovery CLI. Start the chosen version explicitly. For rollback close the new host and use the older folder only when it understands the same storage version and case table. Unknown versions are rejected. To remove the tools, close the host and remove only package files listed in manifest.json and the manifest itself. Remove the stopped driver using the instructions in README.md before deleting the package. Preserve volume directories.

This version refuses old v1 images. Use the original recovery executable for old data. Never overwrite a volume or discard its companion files. The storage layout and recovery procedure are in [STORAGE.md](STORAGE.md).

WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos. [Upstream project](https://github.com/winfsp/winfsp). The WinFsp runtime uses GPLv3 with a conditional FLOSS exception and offers commercial licensing. Rust bindings use LGPL-3.0-only. The release bundles the WinFsp user-mode library and its license. Rebuild and relink using the corresponding source archives and BUILD.md.
