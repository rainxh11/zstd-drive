<p align="center">
  <img src="assets/logo.png" alt="" width="124">
</p>

<h1 align="center">ZstdDrive</h1>

<p align="center">
  Zstandard compression for Windows NTFS folders
</p>

<p align="center">
  <a href="https://github.com/rainxh11/zstd-drive/releases/download/v0.3.2/ZstdDrive-0.3.2-windows-x64.zip"><strong>Download 0.3.2 for Windows x64</strong></a> ·
  <a href="https://github.com/rainxh11/zstd-drive/releases/tag/v0.3.2">Release notes and checksums</a> ·
  <a href="#install-with-scoop">Scoop</a> ·
  <a href="#try-it-in-a-vm">Setup</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#restore-and-recover">Recovery</a>
</p>

Choose an NTFS folder and keep using its existing path. ZstdDrive compresses eligible files in place. Its Rust minifilter and CPU worker use an index of **64 KiB blocks** so an application can read or update part of a file without unpacking the rest. No virtual drive, container or extra drive letter is required.

> [!WARNING]
> **Use disposable data in an isolated Windows 11 x64 test VM.** The driver in the ZIP is unsigned and uses experimental filter identifiers. Normal access to compressed files requires the loaded driver and a running worker. Keep independent backups. Do not use system folders, live virtual disks, databases or important files.

![ZstdDrive Overview showing two active NTFS folders, compression and read throughput, peak speeds and driver cache hits](assets/screenshots/overview.png)

*These screenshots replay telemetry from the 0.3.2 Hyper-V package test in the desktop UI. The overview used deliberately repetitive files. Its 99.8% payload reduction is specific to that fixture.*

## Benchmarks

The Hyper-V host stored the VM on a **Samsung 990 PRO 1 TB NVMe SSD**. ZstdDrive 0.3.2 ran inside the Windows 11 x64 guest on a 2 GiB NTFS VHDX. Both tests used buffered I/O with one request at a time and Windows file caching enabled. The timings include the guest and filesystem overhead.

### Driver cache

![Repeated 4 KiB reads averaged 143.73 microseconds with the driver cache off and 3.30 microseconds with it warm](assets/benchmarks/cache.svg)

The worker served the same 4 MiB working set with the driver cache disabled, then the driver served it from memory after warm-up. The median time per read fell by **97.7%**. This test measures repeated access to data that fits in the cache.

### Plain NTFS vs compressed files

![Plain NTFS and indexed Zstd latencies for first reads, nearby reads, scattered reads and flushed writes](assets/benchmarks/ntfs-vs-zstd.svg)

The paired trials used identical 16 MiB files on the same filtered volume. Nearby reads stayed within one block and took 3.21 µs on plain NTFS and 3.43 µs with indexed Zstd. Scattered reads touched different blocks and cost **186.49 µs** with indexed Zstd versus **4.38 µs** on plain NTFS. Each write crossed a block boundary and included a flush.

[Measurement data](assets/benchmarks/0.3.2.json) · [Test methodology](ntfs/VALIDATION.md) · [Run the benchmark](#measure-performance)

## Try it in a VM

Upgrading from an earlier 0.3.x release? First [restore the test folders and remove the previous service](#restore-and-recover). Install the new dashboard, worker and driver together. The app converts previous two-list configurations to a single effective rule.

Use a dedicated, single-user Hyper-V guest with computer name **`ZDRIVE-LAB`** and an NTFS scratch disk. The supplied installer checks the guest identity. It requires Secure Boot off and [Windows test signing enabled](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/the-testsigning-boot-configuration-option). These settings reduce boot protection. The installer leaves boot policy unchanged.

### Install with Scoop

Run these commands in the guest with [Scoop](https://scoop.sh/) installed.

~~~powershell
scoop bucket add zstd-drive https://github.com/rainxh11/zstd-drive
scoop install zstd-drive/zstd-drive
scoop prefix zstd-drive
~~~

Scoop verifies the archive, adds the `ZstdDrive` command and creates a Start menu shortcut. **Driver setup is separate.** Copy `ZdFilter.sys` and `guest-driver.ps1` from the directory printed by `scoop prefix` into a fresh administrator-controlled folder in the guest. This keeps the signed driver outside Scoop's version directories. Continue with [guest driver setup](#guest-driver-setup).

If the bucket is already registered, use `scoop update` to refresh it. Before running `scoop update zstd-drive` or `scoop uninstall zstd-drive`, follow the [removal steps](#restore-and-recover) and exit the dashboard from the tray.

### Install from the ZIP

Download the [Windows x64 ZIP](https://github.com/rainxh11/zstd-drive/releases/download/v0.3.2/ZstdDrive-0.3.2-windows-x64.zip) and compare its SHA-256 with [SHA256SUMS.txt](https://github.com/rainxh11/zstd-drive/releases/download/v0.3.2/SHA256SUMS.txt). Extract it into a fresh administrator-controlled folder in the guest.

### Guest driver setup

Place the matching x64 Windows SDK [SignTool](https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool) files `signtool.exe` and `mssign32.dll` beside `guest-driver.ps1`. Install the [Visual C++ v14 x64 runtime](https://aka.ms/vc14/vc_redist.x64.exe) if needed.

Open elevated **Windows PowerShell 5.1** in the folder containing the driver. The following command verifies the unsigned 0.3.2 driver, signs the guest copy, loads the demand-start `ZdFilter` service and removes the temporary signing key and certificate.

~~~powershell
.\guest-driver.ps1 -ExpectedHash D851080A1F3A97675CAD7009B10110C80A0AEA9F192B4887C626042E6FF5D6FC
~~~

Launch **ZstdDrive** from Start or run `ZstdDrive.exe` from the extracted ZIP. Choose **Connect filter**, approve the worker prompt, then select **Folders → Add folder**. Use a folder containing copies of test files. Closing the dashboard leaves the worker running. After a reboot, load the installed service with `fltmc.exe load ZdFilter` and reconnect the worker.

The [package guide](ntfs/START-HERE.md) covers the full setup and removal sequence.

## Choose what gets compressed

The worker scans each selected folder and its subfolders. It checks new files after writers close them and periodically rescans for missed changes. **Scan now** runs a scan on demand.

| Control | Behavior |
| --- | --- |
| **Settings → Compress only** | Enter `txt log json` to limit new compression to those extensions. An empty list selects no files. |
| **Settings → Exclude** | Skip matching extensions. The default skips common media, archives, packages and disk formats. Clear the list to allow all eligible files. |
| **Folders → Extension rules** | A folder inherits the global rule until you uncheck **Use global rule** and choose its own mode and list. |
| **Settings → File Explorer** | Install or remove the per-user **Zstd Compressable** directory command. On Windows 11, look under **Show more options**. |

Choose one mode per scope. Rules ignore ASCII case and accept spaces, commas or semicolons. Changing a rule leaves previously compressed files readable. Select **Restore and remove** to turn them back into ordinary NTFS files.

![Folders showing one directory with the global rule and another set to compress only selected extensions](assets/screenshots/folders.png)

Files must be between 64 KiB and 1 GiB and save more than 8 KiB after indexing. ZstdDrive skips hard-linked files, reparse points, system files, read-only files, offline files and files already marked sparse, encrypted or NTFS-compressed. Selected roots cannot overlap.

## Random access and caching

A 4 KiB read that fits inside one block needs at most one block decode. A write spanning two blocks preserves the untouched bytes on either side. Complete aligned overwrites skip reading the old block. Updates write replacement blocks and a checksummed index before publishing the new generation.

The driver shares a **512 MiB decompressed-block cache** across handles by default. It allocates data buffers on demand and evicts the least recently used blocks. A hit avoids a worker round trip. Writes invalidate affected entries across handles. Change the limit from 1 to 4,096 MiB or turn caching off in **Settings**. Changing the limit clears cached data.

<details>
<summary>See the cache, compression threads, extension rules and Explorer controls</summary>

![Settings showing the shared cache meter, four CPU threads, default exclusions and Explorer integration](assets/screenshots/settings.png)

</details>

**Compatibility.** Version 0.3.2 targets buffered file I/O. Memory mapping is blocked on indexed handles. Renaming through those handles, unbuffered access, competing writers and byte-range locking have limitations. Index publication and changes to NTFS file length are separate operations. Read the [storage and I/O details](ntfs/README.md#random-access) before choosing a workload.

## Desktop and tray

Drag the custom caption to move the window or double-click it to maximize and restore. **Settings → Acrylic opacity** controls the background tint from 60% to 100%. Choose **Reduce transparency** for a solid background and **Save appearance** to remember the choice.

Closing the dashboard hides it in the Windows notification area. Click the icon to reopen it. Right-click for the custom menu with worker status, transfer speeds and cache usage. Use the arrow keys and Enter, or press the letter at the right of a row. Escape dismisses the menu. Exiting the dashboard leaves the worker available for tagged files.

![Custom tray menu showing the active folder count, read and compression speeds, cache hits, commands and keyboard shortcuts](assets/screenshots/tray.png)

## Measure performance

**Overview** shows compression and read speeds over one, five or sixty minutes. The active average counts processing time. The peak uses samples taken while the dashboard is open. Cache hits are counted separately from worker throughput.

**Benchmark** writes temporary files in a selected folder, compares one CPU thread with the configured thread count and verifies the recovered bytes. It also measures 4 KiB offset reads and a flushed write against identical plain NTFS files. Nearby reads can hit the cache. First touches and scattered reads may be substantially slower than plain NTFS.

<details>
<summary>See sequential throughput and random-access latency</summary>

![Gold and teal bars comparing plain NTFS and indexed Zstd latency for four buffered access patterns](assets/screenshots/benchmark.png)

</details>

The [Hyper-V validation record](ntfs/VALIDATION.md) includes cache eviction, overlapping reads and writes, worker restart, truncation, zero-filled growth, VHDX reattachment and recovery with the driver unloaded.

## Restore and recover

Compressed data lives in the file's `:ZstdDrive.030` NTFS alternate stream. The main stream is sparse and a reparse tag identifies the format. **Never delete the tag or strip alternate streams.** Restore files before moving them outside a selected folder, changing drive letters, copying them to another filesystem or using backup software that omits streams.

- **Normal removal** — Choose **Folders → Remove → Restore and remove** for each folder. Verify the restored contents, remove the Explorer integration and disconnect the worker. Only then unload and remove the service with `fltmc.exe unload ZdFilter` and `sc.exe delete ZdFilter` in elevated guest PowerShell.
- **Worker unavailable** — Preserve the entire VHDX. Reconnect the worker or use [offline recovery](ntfs/README.md#recovery) on a copy with enough space for the restored contents. The recovery command works with the filter unloaded.
- **Coming from 0.2.x** — Before updating through Scoop, use the [matching legacy tools](https://github.com/rainxh11/zstd-drive/releases/tag/v0.2.1) to export and verify your `.zdrive` data. Version 0.3.2 cannot open those containers.

## Build and test

The current desktop app, filter and shared protocol live in [`ntfs/`](ntfs/). Follow the [Windows build instructions](ntfs/README.md#build-on-windows) for Rust, MSVC, LLVM, SDK and WDK prerequisites. From the repository root in PowerShell 7, build the matching pair and package it with the guest scripts.

~~~powershell
. .\scripts\dev.ps1
cargo test --manifest-path ntfs\Cargo.toml --release --locked
cargo build --manifest-path ntfs\Cargo.toml --release --locked
.\ntfs\build-filter.ps1
.\ntfs\package.ps1
~~~

The build produces unsigned images. The [Hyper-V harness](ntfs/README.md#automated-hyper-v-run) signs and loads only the guest copy. The older root workspace and virtual-drive packaging scripts remain available for legacy development.

ZstdDrive is licensed under [GPLv3](LICENSE). The Windows ZIP includes dependency and font notices. The [matching source archive](https://github.com/rainxh11/zstd-drive/releases/download/v0.3.2/ZstdDrive-0.3.2-source.zip) includes the build and test scripts.
