# ZstdDrive for Windows 11 x64

Extract the complete portable ZIP to NTFS and start `ZstdDrive.exe`. Keep `zdrive.exe`, `zd-windows.exe`, `recovery\zdrive.exe` and the notices together. The desktop expects the custom sparse .zdrive format 2. Keep `driver` and `zd-driver.exe` beside the desktop. On startup, approve the administrator prompt to install the bundled test driver in a disposable VM. If Windows blocks the driver, offline tools remain available. See README.md for boot policy and removal.

**Experimental scratch storage.** Use independent copies. Keep tools, source code, programs and build scripts on NTFS. Direct execution from a session drive failed with Windows error 1005. A successful demonstration does not qualify daily workloads or sole copies.

## Use the desktop

- To persist permissions, enable **Windows permissions and relative symlinks** during creation. Your account and SYSTEM inherit access. Keep the matching recovery tools. Older builds cannot read this optional format. Export stores ACLs and symlinks in the manifest only.
- For Windows applications that resolve DOS or GUID paths, run the app as administrator and enable **Use Windows Mount Manager** on the closed volume. It applies to one manual mount and makes the letter visible system-wide. Auto-mount remains session-local. Keep live WSL disks on native NTFS pending full compatibility testing.

- Use **Open container** for a closed file. **New volume** defaults to a logical quota of 2 GiB, 64 KiB chunks and Zstd level 3. Select a local fixed NTFS folder in Browse. The suggested path uses a new private child directory. Use the slider, edit the number or click the chevrons to select 1 through 1,024. Pick MB, GB or TB. Each unit is 1,024 times the preceding unit. A larger logical quota reserves no host space.
- Select a saved volume under **Volumes** to switch between containers. Each entry shows its logical size and current status or verified drive letter. Opening a container saves its path and UUID. Auto-mount stays opt-in.
- Open the drive letter dropdown, choose a free letter, then choose **Mount**. Drive letter, chunk size and compression level dropdowns support arrows, Enter and Escape. Right-click a text field for Cut, Copy, Paste, Select all or Clear. Wait for verified status before opening a drive. When the backing disk limits writes, check its free space under **Available to write**. Scroll or move to the right edge to reveal a draggable scrollbar.
- Minimize sends the window to the taskbar. **X** and **Alt+F4** hide it in the notification area even while idle. Click the tray icon to restore. To quit, right-click the icon and choose **Exit ZstdDrive**. Close open handles and retry if busy. Use the drive buttons to switch sessions and unmount each before exiting. **Exit ZstdDrive** can unmount the last drive and exit.
- On an unmounted volume, choose **Delete volume…** and verify the path. **Remove from list** clears the entry and its settings and keeps the container. **Delete permanently** also deletes the file and everything inside it, bypassing the Recycle Bin. At startup, missing files saved for auto-mount or automatic shrink show **Missing** with only **Remove from list…** available.
- Choose **Shrink…** on a clean, unmounted volume and follow the progress bar. Allow temporary room for a copy of the live compressed data plus metadata and the host reserve. The quota stays the same.
- Under **Automatic shrink**, enable **After every clean unmount**, **On a schedule**, or both. Drag the arc, use the chevrons or enter a number and choose minutes, hours or days. The interval ranges from 30 minutes to 30 days. Scheduled work waits while mounted. Leave the app in the tray to run it. Use **Settings** to remove a saved schedule even for an unavailable file.
- If a supervised host crashes, the tray icon gains a red badge and the desktop attempts up to five restarts. A successful mount clears the badge. The retry budget resets after 30 healthy seconds. If all retries fail, use **Copy details** to save the diagnostic report, then **OK** to exit the desktop. The dialog includes the last 8 KiB of each output stream and the log paths. Other healthy hosts continue running.
- After an interrupted controller, restart the same package in the same Windows session. The app verifies the original host process, mount ID, volume and mapping. On uncertainty use **Refresh status** or inspect the known letter with `zdrive stats Y: --json` (substitute the actual letter). Do not assume a missing process closed cleanly. A saved record can be set aside in Details when obsolete. This never removes a volume or stops another host.
- After an abnormal exit preserve the entire directory and work from a duplicate. **Recovery** can inspect a closed volume, perform a full check and export into a fresh folder. Export can expand sparse files and does not preserve timestamps or permissions. Keep partial output. Retry to a fresh folder. Keep JSON Lines manifests private. Standalone `recovery\zdrive.exe` can also inspect, check and export.
- Session records, host diagnostic messages and export manifests are kept under the current user's Local AppData in `50LAB ZDrive`. Font and library notices are under `desktop-notices` in portable builds.

## Performance

**Settings → Compression threads** sets the default for new writes. Auto uses up to 32 available logical processors. On each volume, select **Global**, **Auto** or 1–32. The benchmark compares encoding and full write throughput at 1, 2, 4, 6, 8 and 12 threads using five verified passes after warm-up. Small writes may fill only one chunk and use one thread.

**Settings → GPU decompression** controls the default for all volumes. On a volume, select **Global**, **On** or **Off**. Overrides follow the volume UUID. Changing the setting also updates managed mounts. GPU comparison is off by default. On enables a DirectStorage worker for large cache misses. The CPU still returns verified data because the measured GPU paths did not qualify for live reads. The volume page shows the current mode, comparison count or fallback reason. Missing optional files leave CPU access available.

**Benchmark** lists fixed NTFS drives by letter and physical disk number. The shortcut on a volume selects its backing drive. Run it to compare CPU, two-worker CPU, DirectStorage memory and file queues, D3D12 compute and a forced runtime CPU control. Each run creates a private 16 MiB logical test file inside a new sparse container, validates it and removes the disposable volume after success. The selected drive must have room for 96 MiB above the host reserve. The separate unbuffered read measures stored bytes. The comparison uses uncompressed bytes and a warm Windows cache. Results are per drive for this app session. Verification errors may leave a private fixture for inspection.

Mounted volumes show read and write throughput over the last hour of this session. Rates count successful filesystem transfers. The chart leaves gaps during missed samples and starts fresh on remount. Right-click the tray icon for current rates. Sampling continues while hidden.

## Startup and configuration

The first normal launch creates `%USERPROFILE%\.zdrive\config.toml`. It stores `start_with_windows`, appearance (opacity, reduced transparency and motion), the saved volume and auto-mount lists, `compression_threads` (0 for Auto), `thread_overrides`, `gpu_enabled` and per-UUID `gpu_overrides`. Close the app before editing this file by hand. Invalid settings are left in place for correction and automatic mounting is skipped.

**Start ZstdDrive with Windows** is on by default. The app checks the current user's `ZstdDrive` value in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` at each normal launch and when saving preferences. It restores a missing or stale command using the quoted full path of the current executable and `--startup`. Turn it off in **Settings** to remove that value and keep it off, including before deleting a portable installation. After moving the package, start the new copy once to update the path.

The auto-mount list starts empty. Open an existing volume, select a letter and enable **Auto-mount on … at startup**. You can also enable it on a verified mounted drive. Repeat for other files using distinct letters. On each app launch, including manual launches, ZstdDrive first checks saved sessions. It verifies the configured local file, UUID and free letter before a new mount. It never substitutes a different letter. Select a drive's error to diagnose a missing file, changed identity or busy letter. Disable the volume toggle or use **Remove** in **Settings** to stop future automatic mounting. Removing an entry leaves its current mount alone.

## Build

Run from the desktop source directory using the pinned Rust 1.100.0 MSVC toolchain and Windows SDK. Choose a private build directory with enough space beyond the host reserve.

```powershell
$env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA ("zd-desktop-build-" + [guid]::NewGuid())
cargo build --release --locked
cargo fmt --check
cargo clippy --release --locked --workspace --all-targets -- -D warnings
cargo test --release --locked --workspace
```

Pass the absolute release GUI path as `-Gui` to the root package script. The desktop stage adds the executable and notices before manifest hashing. The package smoke test uses Windows UI Automation and launches with `--isolated-test` in an unrelated working directory. This QA mode requires the same disposable directory in the child process's `USERPROFILE` and `LOCALAPPDATA` and skips startup registration.

For the opt-in managed lifecycle test, run `./managed.ps1 -Bin <matching release tools directory> -Drive <free letter>` after reserving an unused host letter. Follow the Windows host scratch runbook. Keep fixtures and evidence for diagnosis. The script will not detach an existing mount or clean up unrelated files.
