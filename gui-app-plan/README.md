# ZstdDrive desktop app · Option B

Build a Windows 11 x64 tray app that starts, monitors and safely stops **one separate filesystem process**. A user can create a container, mount it on a chosen drive, close the window, keep working and unmount from the tray. If the GUI crashes, the drive stays available and the next launch can reconnect to that same host.

This is an implementation plan. All GUI milestones and acceptance tests are pending. The [existing storage engine](../README.md) remains experimental. Keep independent copies and run programs and build scripts from NTFS.

## Process boundaries

| Process | Responsibility | Lifetime |
|---|---|---|
| `ZstdDrive.exe` (new) | GPUI window and popup, Windows tray icon, preferences, confirmations and session supervision | One controller per user and interactive session. Hiding the window leaves it running. |
| [`zd-windows.exe`](../crates/zd-windows/src/main.rs) (existing) | Own the container lock, WinFsp callbacks, Zstd, SQLite, live stats and shutdown | One foreground host per mount, launched without a console window. Survives loss of the controller. |
| [`zdrive.exe`](../crates/zd-cli/src/main.rs) (existing) | Create, inspect, check and export through short-lived commands | One process per job. Preserve the standalone recovery copy and the public CLI. |

Launch the host directly so the controller owns a handle to the actual filesystem process. The current CLI's `mount` command starts that same host and waits for it. Avoid an extra long-lived intermediary. Reuse the existing restricted local named pipe for live control. The desktop app never opens SQLite or loads WinFsp itself.

**Scope for the first release.** Preserve the [design system](../ui-design-system/README.md), 50LAB ZDrive identifiers, format v1, private local NTFS backing and session drive semantics. Allow other CLI mounts to coexist. Exclude a service, login startup, automatic mounting, discovery scans, multi-volume management, compaction, migration and automatic repair. WinFsp remains a separate prerequisite for mounting.

## Implementation order

| Milestone | Deliverable | Exit check |
|---|---|---|
| 1 · Controller | [Process and control contract](01-controller.md). Add a small `zd-control` library, typed replies, host supervision and managed launch identity. Keep Win32 calls in `zd-platform`. | A headless test creates a disposable volume, mounts it, checks identity, writes and reads bytes, handles busy, stops and reopens it. Existing CLI tests still pass. |
| 2 · First desktop workflow | [Desktop and tray](02-desktop-and-tray.md). Add `zd-gui` with a Windows GUI binary, shared state, design tokens, Volumes, New volume, dashboard and confirmation. | From the main window alone, complete create → explicit mount → open in Explorer → unmount → remount. A slow host leaves the window responsive. |
| 3 · Tray and reconnect | Implement the custom popup, close and exit policy, single-instance activation and restart reconciliation. | Hide, restore, restart Explorer, lose and reopen the GUI, then safely stop the original host. An unrelated mount remains untouched. |
| 4 · Recovery and appearance | Finish offline check and export, error states, accessible controls, material fallbacks, preferences and About. | Export verified files without WinFsp. Every action remains reachable at minimum size, with keyboard and in high contrast. |
| 5 · Portable build | [Qualification and packaging](03-acceptance.md). Ship the GUI alongside the current tools and notices. | Repeat the lifecycle from the extracted ZIP, verify rollback and record actual results and pending cases. |

**First demo.** From an empty app, create a 2 GiB volume at a new private path, choose a free letter and mount it. Save a document, hide the dashboard and reopen the drive from the tray. Hold a file open to show a refused unmount. Close it, retry, then remount and compare the file contents. Finish with **Unmount and exit**. The container stays on disk.

Use the [design sheet](../ui-design-system/specimen.html) for appearance and the [review checklist](../ui-design-system/04-review.md) for Windows validation. The sample values are illustrations. No workload qualification or storage guarantees change when the GUI ships.
