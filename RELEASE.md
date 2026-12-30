# ZDrive v2 storage · Experimental Windows x64 build

Local evaluation only. The portable kit contains the CLI, WinFsp host and a standalone recovery copy. Desktop builds also include the window and tray application. WinFsp is a separate prerequisite. Extracting the package leaves drivers, startup, PATH and existing containers unchanged.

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

Extract the ZIP into a new user-owned application directory. Keep containers in separate directories. To upgrade, stop mounts and extract the new version alongside the previous one. Compare the manifests and check the closed volume with the new recovery CLI. Start the chosen version explicitly. For rollback close the new host and use the older folder only when it understands the same storage version and case table. Unknown versions are rejected. To remove the tools, close the host and remove only package files listed in manifest.json and the manifest itself. Leave volume directories and the separately installed WinFsp runtime intact.

This version refuses old v1 images. Use the original recovery executable for old data. Never overwrite a volume or discard its companion files. The storage layout and recovery procedure are in [STORAGE.md](STORAGE.md).

WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos. [Upstream project](https://github.com/winfsp/winfsp). The WinFsp runtime uses GPLv3 with a conditional FLOSS exception and offers commercial licensing. Rust bindings use LGPL-3.0-only. This local build includes no WinFsp runtime or third-party installer. Distribution and relinking obligations require review before release.
