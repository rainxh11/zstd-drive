<p align="center">
  <img src="assets/logo.png" alt="ZstdDrive" width="168">
</p>

<h1 align="center">ZstdDrive</h1>

<p align="center">
  Mount a compressed drive on Windows and keep its contents in one sparse <code>.zdrive</code> file.
</p>

<p align="center">
  <a href="https://github.com/rainxh11/zstd-drive/releases/tag/v0.2.1"><strong>Download for Windows x64</strong></a> ·
  <a href="#install-with-scoop">Scoop</a> ·
  <a href="#command-line">CLI</a> ·
  <a href="#benchmarks">Benchmarks</a>
</p>

Choose a capacity, assign a drive letter and copy files in Explorer. You can give a volume 100 GiB of logical space without reserving 100 GiB on your SSD. Write data and the backing file grows. Delete files, close the last open handle and whole unused ranges return to NTFS. Your drive letter keeps the same capacity.

![A mounted 100 GiB volume showing logical usage and host allocation](assets/screenshots/mounted.png)

> [!WARNING]
> **Experimental scratch storage.** Keep independent copies of important data. The default session mount can return Windows error 1005 when launching programs. See [Windows compatibility](#windows-compatibility) and the [test results](RELEASE.md) before choosing a workload.

## Install

Use **Windows 11 x64** and a fixed local **NTFS** drive. Version 0.2.1 is a **power-user release**. The app and setup are unsigned. The kernel driver is self-signed for test mode and standard Windows policy can block it. The package includes the Rust filesystem driver and the WinFsp user-mode DLL. There is no separate WinFsp installation. Keep live disks and important files on native NTFS.

On minimal Windows images, install the [Microsoft Visual C++ v14 x64 Redistributable](https://aka.ms/vc14/vc_redist.x64.exe) before running setup if `VCRUNTIME140.dll` is missing.

Setup and normal desktop startup check the exact driver build. Approve the Windows administrator prompt to install the missing driver. The Windows service is **ZstdDrive** and the image is **%SystemRoot%\System32\drivers\ZstdDrive.sys**. The private runtime uses ZstdDrive.Disk and ZstdDrive.Net. It leaves existing WinFsp services alone and never selects them for mounting. If installation fails, you can still inspect, check and export closed volumes.

Open **Settings → Rust filesystem driver** to see the status of this exact build. Choose **Install driver** to retry a skipped installation or **Start driver** if already installed but stopped. Use **Refresh status** after changes outside the app. When the status reads **Installed · Running**, you can mount a volume.

A self-signed test certificate does not enable normal kernel loading. If Windows blocks this driver, only use a dedicated test VM with Secure Boot off and [Windows test signing enabled](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/the-testsigning-boot-configuration-option). Changing boot protection can trigger BitLocker recovery. ZstdDrive never changes boot policy or installs a trusted root. Restart the guest after boot changes, then reopen ZstdDrive.

### Windows setup

1. Open the [0.2.1 release](https://github.com/rainxh11/zstd-drive/releases/tag/v0.2.1) and download the `-setup.exe` asset. Compare `Get-FileHash .\ZstdDrive-0.2.1-setup.exe` with `SHA256SUMS.txt`.
2. Choose a new or empty folder. By default, use `%LOCALAPPDATA%\Programs\ZstdDrive`. Choose whether to create a desktop shortcut and launch immediately.
3. Click **Install**. Setup checks the embedded ZIP and each file before moving the complete package into place.

<details>
<summary>See Windows setup</summary>

![Setup folder, launch and shortcut options](assets/screenshots/setup.png)

</details>

Prefer a portable copy? Extract the complete `-portable.zip` to a stable NTFS folder and open `ZstdDrive.exe`. Keep the executables, `driver`, `gpu`, `recovery` and notices together. Neither method adds a command to PATH.

### Install with Scoop

With [Scoop](https://scoop.sh/) installed, add this repository as a bucket and install the Windows x64 package. The same driver policy requirements apply.

~~~powershell
scoop bucket add zstd-drive https://github.com/rainxh11/zstd-drive
scoop install zstd-drive/zstd-drive
zdrive --version
~~~

Open **ZstdDrive** from Start or run `ZstdDrive.exe`. Before updating, disable **Start ZstdDrive with Windows**, unmount every drive and exit from the tray. For upgrades from 0.2.0 or when changing the driver build, restart Windows and run the old package’s **zd-driver.exe remove** as administrator before updating. Leave unrelated WinFsp services installed. Refresh the bucket and update the package.

~~~powershell
scoop update
scoop update zstd-drive
~~~

For a manual upgrade or removal, disable auto-start, unmount everything, exit, then restart Windows. Before deleting the old package, run its `zd-driver.exe remove` in an elevated terminal. It only removes its own stopped driver. Uninstall with `scoop uninstall zstd-drive` or remove the app folder. Keep containers and backups separately.

## Your first drive

1. Open **New volume** and choose **Browse**. Pick a local NTFS location outside sync folders. Use a new subfolder so you get a private directory for your account.
2. Under **Logical quota**, drag the slider, type a number or use the chevrons to step from 1 to 1,024. Choose **MB**, **GB** or **TB**. For a 1 TiB volume, select **1 TB** or **1,024 GB**. Start with **64 KiB** chunks and **Zstd level 3**. Choose **Create volume**.
3. Select a free drive letter, choose **Mount**, then open the drive in Explorer. Only files you put on the new drive participate in compression.
4. Open **Volumes** to compare logical usage with **Allocated on host** and see the last hour of reads and writes. Right-click the tray icon for current speeds. Scroll or move to the right edge to reveal the scrollbar.
5. Close files and choose **Unmount** when finished. Use **Open container** to mount the same file later.

Under **Volumes**, choose a saved file to switch to it. The badge shows its verified drive letter or current status, and the size is its logical quota. Opening a volume adds it to the list. Enable **Auto-mount** to mount it at startup.

**Window controls.** Minimize sends the window to the taskbar. Click the middle button to maximize or restore. **X** and **Alt+F4** hide the window in the tray, even when no drives are mounted. Click the tray icon to reopen the window. To quit, right-click the tray icon and choose **Exit ZstdDrive**.

| Create a volume | Manage startup and GPU settings |
| --- | --- |
| ![New volume form](assets/screenshots/create.png) | ![Settings and automatic mounts](assets/screenshots/settings.png) |

**Startup.** On first launch the desktop app enables startup for your account by default. Change this in **Settings**. Enable **Auto-mount** on individual volumes to restore them at launch. Preferences live in `%USERPROFILE%\.zdrive\config.toml`. Use the same Windows account to mount them again.

**Space.** Compare **Available to write** with free space on the disk holding the `.zdrive` file. Windows shows the smaller of unused quota and the estimated space for uncompressed data after reserves. A large, empty volume can still show a red bar when the backing disk has much less space than the quota. Free space on that disk to increase the write budget. See [storage layout and reclamation](STORAGE.md).

## Windows compatibility

You can choose two independent options. Both start off.

| Option | When to use it | What changes |
| --- | --- | --- |
| **Windows permissions and relative symlinks** in **New volume** | An application needs to change file permissions or use relative links | The new volume stores Windows security descriptors and relative link targets. Your account and SYSTEM initially have full access. Keep this build's recovery tools. Earlier builds reject the extended format. |
| **Use Windows Mount Manager** on a closed volume | An application needs a DOS or volume GUID path, or encounters error 1005 | Run ZstdDrive as administrator and enable this option before the next manual mount. The drive letter becomes visible system-wide. File permissions still apply. Automatic mounts stay in your session. |

You can use Mount Manager on existing volumes. To use persistent permissions, create a new volume, copy your files while applications are closed and verify them before retiring the original. No existing volume is converted automatically.

To try both options in an elevated PowerShell window, choose a fresh folder and an unused letter.

~~~powershell
.\zdrive.exe create D:\Volumes\Compat\work.zdrive --quota 20GiB --windows-metadata
.\zdrive.exe mount D:\Volumes\Compat\work.zdrive --drive X: --mount-manager
~~~

From another elevated terminal, check `.\zdrive.exe stats X: --json` and use `.\zdrive.exe unmount X:` when finished. A failed Mount Manager request reports an error. Creating symlinks requires the usual Windows privileges. Targets must point within the link's directory or its descendants. Absolute links, parent traversal, junctions and hard links are unsupported.

## Docker Desktop and WSL 2

Keep the live Docker disk image on a fixed NTFS drive, outside your mounted ZstdDrive. Choose the location under **Docker Desktop → Settings → Resources → Advanced**. You can keep offline copies on ZstdDrive. A successful file copy alone does not verify that WSL can attach the disk.

**A live Docker VHDX on a ZstdDrive mount caused a Windows blue screen with WinFsp 2026.** The crash occurred during virtual disk expansion after Docker had started successfully. Keep live VHDX files off these mounts. The [Rust driver](winfsp/rust/README.md) preserves the patched transfer logic. It passed isolated [guest VHDX tests](winfsp/rust/GUEST.md). Docker and WSL remain unqualified.

If a move to ZstdDrive left Docker Desktop stopped with `Wsl/0x800703ed` during `--import-in-place`, keep the source mounted. For the two-disk layout with `main\ext4.vhdx` and `disk\docker_data.vhdx`, use PowerShell 7.2 or later from the installation folder. Choose a new top-level directory on NTFS.

~~~powershell
docker desktop stop
.\recovery\restore-docker-desktop.ps1 -Destination D:\DockerDesktop -WhatIf
.\recovery\restore-docker-desktop.ps1 -Destination D:\DockerDesktop
docker desktop start
docker --context desktop-linux info
~~~

The [recovery script](scripts/restore-docker-desktop.ps1) refuses an existing Docker WSL registration or an unexpected layout. It verifies both copies with SHA-256, backs up the settings beside `settings-store.json` and switches the disk paths. Keep the originals until you have checked your images, containers and volumes. New Docker writes go to NTFS and do not update the copies on ZstdDrive.

## Compression threads

Set **Settings → Compression threads** to **Auto** or choose 1–32 threads. Auto uses the logical processors available to each host, capped at 32. On a volume page, choose **Global** to follow Settings, **Auto** to detect the thread count independently, or a fixed number. Changes apply to new writes on mounted drives without converting the container.

Large writes compress independent chunks in parallel. A single chunk still uses one thread. If you run several drives at once, try a smaller limit on each one. Open **Benchmark** to compare thread counts on your backing drive.

## Windows file ownership

New containers explicitly belong to the Windows account that created them. Earlier builds run as administrator could assign ownership to the local Administrators group. When mounting or shrinking one of these files, ZstdDrive checks the private directory, inherited access rules and the owner recorded inside the container before correcting its Windows owner. It leaves the access rules and file contents intact.

For an offline correction, verify the UUID with `zdrive inspect` and use `zdrive repair-owner "D:\Volumes\projects.zdrive" --uuid <volume-uuid>`. The command refuses shared files, hard links and containers belonging to another account.

## If a mount crashes

A red tray badge indicates a failure. When a supervised host exits unexpectedly, the desktop retries up to five times using the same volume UUID and drive letter. It checks that the letter is free before starting a replacement. After 30 seconds of healthy operation the retry count resets. Reopen any interrupted files and verify recent writes. Unsaved application data may be lost.

After the fifth failed retry, the desktop shows the last host output and paths to both logs. Use **Copy details** to save the report before pressing **OK** to exit. Other healthy hosts continue running. Reopen the same desktop package to reconnect.

## Remove a volume

Unmount the drive, open **Volumes** and choose **Delete volume…**. Check the full path in the confirmation dialog.

- **Remove from list** clears the saved entry and its settings. Keep the file and reopen it later with **Open container**.
- **Delete permanently** also deletes the container and all files inside it. This skips the Recycle Bin.

If a saved volume, auto-mount or shrink schedule points to a file that is absent at launch, the volume appears as **Missing**. Its only action is **Remove from list…**. If you moved the file, remove the old entry and open it at its new location.

## Reclaim space

Close open files, unmount the drive, then choose **Shrink…** on its volume page. Confirm **Shrink volume** and follow the percentage bar. Shrinking packs the live data and index into a shorter file and preserves the quota. Compare **Size on disk** before and after. Windows may have already released most of the empty space.

In **Volumes → Automatic shrink**, choose either or both options for each volume.

- **After every clean unmount** runs once the desktop app confirms the drive has closed.
- **On a schedule** lets you drag the arc or type a whole number and choose minutes, hours or days. The arrows step by one. Choose any interval from **30 minutes to 30 days**.

Keep ZstdDrive running in the tray for scheduled work. A due job waits for a clean unmount and never disconnects a drive. If you exit, the app checks for overdue work at the next launch. A successful shrink restarts the interval. Remove saved schedules in **Settings**.

Keep an independent copy. For fragmented volumes, leave room on the backing disk for a temporary copy of the live compressed data plus metadata and the free-space reserve.

![Automatic shrink after unmount and every three hours](assets/screenshots/schedule.png)

## Benchmarks

I measured a **Samsung 990 PRO NVMe SSD** with an **AMD Ryzen 5 5600G** and **AMD Radeon RX 7900 series** graphics on Windows 11 x64. I report the GPU at family level. For each decoder I used a temporary 16 MiB volume with 256 chunks, warmed it once and took the median of five verified runs.

| Decoder | Throughput (MiB/s) | Median time (ms) |
| --- | ---: | ---: |
| **CPU, two workers** | **2,351.56** | **6.80** |
| CPU, one worker | 1,705.21 | 9.38 |
| DirectStorage GPU, file input | 1,252.54 | 12.77 |
| DirectStorage CPU control | 988.57 | 16.19 |
| DirectStorage GPU, memory input | 850.57 | 18.81 |
| D3D12 compute | 740.64 | 21.60 |

Two CPU workers finished about **1.88×** as much data per second as the fastest GPU path. These numbers include warm Windows cache reads, transfers and output verification. Use them to compare decoder paths. Sustained SSD speed and file copies through WinFsp can differ substantially.

Choose **Benchmark**, select the host drive where you plan to store your container and run the comparison. Each test uses its own temporary `.zdrive`. Check the physical disk number because two drive letters can share one SSD.

The **CPU compression** table compares 1, 2, 4, 6, 8 and 12 threads. Each row uses level 3 and 64 KiB chunks, one warm-up, then five timed 16 MiB writes. **Encode** measures parallel frame preparation and compression. **Write** includes storage and flush. I verify each pass outside the timer. Choose the setting with the best sustained write rate for your workload.

**GPU decompression** is off by default. Set it globally in **Settings**, then inherit or override it on each volume. In this release you can compare GPU results against CPU output on eligible reads. The CPU still supplies all mounted reads. No GPU path met both speed and latency requirements in my tests.

[Per-drive measurements](results/gpu-drives.csv) · [GPU methodology](GPU.md) · [Filesystem tests](RESULTS.md)

## Command line

Open PowerShell in the installation folder. With Scoop you can use `zdrive` anywhere in place of `.\zdrive.exe`. Pick an unused letter and keep the printed file path and UUID.

For drive arguments you can enter `Z`, `Z:`, `Z:\` or `Z:/` in either case. Use `zdrive stats Z: --json` for a mounted drive and `zdrive inspect "D:\Volumes\projects.zdrive"` for a closed container. If no host answers, check the mount in **Volumes**. A saved drive letter alone doesn't mean the volume is mounted.

For CLI-only use, run `zd-driver.exe ensure` once and approve UAC, then check `zd-driver.exe status`. To run the Windows filesystem host directly, use `.\zd-windows.exe mount "D:\Volumes\projects.zdrive" --drive Z:`. You can also put the letter directly after the path. Run `.\zd-windows.exe --help` for usage. A drive letter alone starts a read-only WinFsp test that ends when you press Enter.

~~~powershell
$dir = Join-Path $env:LOCALAPPDATA ("ZDrive-" + [guid]::NewGuid())
$volume = Join-Path $dir "projects.zdrive"
$volume
.\zdrive.exe create $volume --quota 100GiB --chunk 64KiB --level 3
if ($LASTEXITCODE) { throw 'Creation failed' }
.\zdrive.exe mount $volume --drive Z:
~~~

Use `--threads 6` on either mount command for six compression threads. Omit it or use `--threads 0` for automatic selection. Check `compression_threads` in the JSON stats for the effective limit.

Leave the mount running in the foreground. In a second PowerShell window, check the mapping and compare the UUID with the one from creation before writing to the drive. Close open files before unmounting.

~~~powershell
$info = .\zdrive.exe stats Z: --json | ConvertFrom-Json
$info
# After confirming the volume and closing your files
.\zdrive.exe unmount Z: --uuid $info.uuid
~~~

Once the mount process exits, you can also pack the volume from the first window. Check the UUID against the value printed at creation before proceeding.

~~~powershell
$closed = .\zdrive.exe inspect $volume | ConvertFrom-Json
$closed.uuid
.\zdrive.exe shrink $volume --uuid $closed.uuid
~~~

List available drives and compare compression threads and decoders on the host disk.

~~~powershell
.\zdrive.exe drives
.\zdrive.exe benchmark --drive C:
.\zdrive.exe mount --help
.\zdrive.exe features
~~~

## Check and recover files

After an unexpected stop, preserve the original container and work on a copy. In **Recovery**, inspect a closed volume, run a full check and export to a fresh directory. From the first terminal you can use the standalone recovery tool after the mount exits.

~~~powershell
.\recovery\zdrive.exe inspect $volume
.\recovery\zdrive.exe check $volume --full
if ($LASTEXITCODE) { throw 'Check failed. Keep the original container.' }
.\recovery\zdrive.exe export $volume "$dir-recovered" > "$dir-manifest.jsonl"
if ($LASTEXITCODE) { throw 'Keep the source, partial export and manifest.' }
~~~

Allow space for the full logical size of sparse files. Export recovers names and data, with hashes and metadata in the JSON Lines manifest. On Windows metadata volumes, security descriptors and relative symlinks are recorded only in the manifest. Export never follows or installs the links. Keep the manifest private. For legacy v1 volumes, use the matching original recovery tool and copy verified exports into a fresh v2 volume.

## Build and test

ZstdDrive 0.2.1 is licensed under [GPLv3](LICENSE). WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos. See [WinFsp source](https://github.com/winfsp/winfsp) and the [WinFsp license](winfsp/rust/License.txt). The release includes source archives for ZstdDrive and the matching upstream library. Third-party components retain their own licenses.

Follow the [Windows build guide](BUILD.md) for toolchains, packaging and tests. See [WinFsp](https://github.com/winfsp/winfsp) for the filesystem runtime and license. Find bundled dependency notices in `desktop-notices` and `gpu`.
