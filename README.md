<p align="center">
  <img src="assets/logo.png" alt="" width="124">
</p>

<h1 align="center">ZstdDrive</h1>

<p align="center">
  Zstandard compression for Windows NTFS folders
</p>

<p align="center">
  <a href="https://github.com/rainxh11/zstd-drive/releases/download/v0.3.0/ZstdDrive-0.3.0-windows-x64.zip"><strong>Download 0.3.0 for Windows x64</strong></a> ·
  <a href="https://github.com/rainxh11/zstd-drive/releases/tag/v0.3.0">Release notes and checksums</a> ·
  <a href="#try-it-in-a-vm">Setup</a> ·
  <a href="#restore-and-recover">Recovery</a>
</p>

Choose an NTFS folder and keep using its existing path. ZstdDrive compresses eligible files in place. Its Rust minifilter and CPU worker use an index of **64 KiB blocks** so an application can read or update part of a file without unpacking the rest. No virtual drive, container or extra drive letter is required.

> [!WARNING]
> **Use disposable data in an isolated Windows 11 x64 test VM.** The driver in the ZIP is unsigned and uses experimental filter identifiers. Normal access to compressed files requires the loaded driver and a running worker. Keep independent backups. Do not use system folders, live virtual disks, databases or important files.

![ZstdDrive Overview showing two active NTFS folders, compression and read throughput, peak speeds and driver cache hits](assets/screenshots/overview.png)

*The screenshots replay telemetry recorded during the packaged Hyper-V test in the desktop UI. The overview used deliberately repetitive files. Its 99.8% payload reduction is specific to that fixture.*

## Try it in a VM

1. Use a dedicated, single-user Hyper-V guest with computer name **`ZDRIVE-LAB`** and an NTFS scratch disk. The supplied installer checks the guest identity. It requires Secure Boot off and [Windows test signing enabled](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/the-testsigning-boot-configuration-option). These settings reduce boot protection. The installer leaves boot policy unchanged.
2. Download the [Windows x64 ZIP](https://github.com/rainxh11/zstd-drive/releases/download/v0.3.0/ZstdDrive-0.3.0-windows-x64.zip) and compare its SHA-256 with [SHA256SUMS.txt](https://github.com/rainxh11/zstd-drive/releases/download/v0.3.0/SHA256SUMS.txt). Extract it into a fresh administrator-controlled folder in the guest.
3. Place the matching x64 Windows SDK [SignTool](https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool) files `signtool.exe` and `mssign32.dll` beside the app. Install the [Visual C++ v14 x64 runtime](https://aka.ms/vc14/vc_redist.x64.exe) if needed.
4. Open elevated **Windows PowerShell 5.1** in the extracted folder. The following command verifies the unsigned 0.3.0 driver, signs the guest copy, loads the demand-start `ZdFilter` service and removes the temporary signing key and certificate.

~~~powershell
.\guest-driver.ps1 -ExpectedHash 977CD9562EDECC26D2C0FEEED0CB00E3D0AF7C959737B524C4B4143D38CCD0CF
.\ZstdDrive.exe
~~~

5. Choose **Connect filter**, approve the worker prompt, then select **Folders → Add folder**. Use a folder containing copies of test files. Closing the dashboard leaves the worker running. After a reboot, load the installed service with `fltmc.exe load ZdFilter` and reconnect the worker.

The [package guide](ntfs/START-HERE.md) covers the full setup and removal sequence.

## Choose what gets compressed

The worker scans each selected folder and its subfolders. It checks new files after writers close them and periodically rescans for missed changes. **Scan now** runs a scan on demand.

| Control | Behavior |
| --- | --- |
| **Settings → Only compress** | Enter `txt log json` to limit new compression to those extensions. Leave it empty to allow all extensions. |
| **Settings → Exclude** | Skip matching files even if included. Defaults cover common video, audio, image, archive, package and disk formats. |
| **Folders → Extension rules** | Inherit or replace each list independently. Uncheck **Use global list** and clear a field to remove that restriction for one folder. |
| **Settings → File Explorer** | Install or remove the per-user **Zstd Compressable** directory command. On Windows 11, look under **Show more options**. |

Rules ignore ASCII case and accept spaces, commas or semicolons. Changing a rule leaves previously compressed files readable. Select **Restore and remove** to turn them back into ordinary NTFS files.

![Folders showing one directory with inherited rules and one with custom inclusion and exclusion lists](assets/screenshots/folders.png)

Files must be between 64 KiB and 1 GiB and save more than 8 KiB after indexing. ZstdDrive skips hard-linked files, reparse points, system files, read-only files, offline files and files already marked sparse, encrypted or NTFS-compressed. Selected roots cannot overlap.

## Random access and caching

A 4 KiB read that fits inside one block needs at most one block decode. A write spanning two blocks preserves the untouched bytes on either side. Complete aligned overwrites skip reading the old block. Updates write replacement blocks and a checksummed index before publishing the new generation.

The driver shares a **512 MiB decompressed-block cache** across handles by default. It allocates data buffers on demand and evicts the least recently used blocks. A hit avoids a worker round trip. Writes invalidate affected entries across handles. Change the limit from 1 to 4,096 MiB or turn caching off in **Settings**. Changing the limit clears cached data.

<details>
<summary>See the cache, compression threads, extension rules and Explorer controls</summary>

![Settings showing the shared cache meter, four CPU threads, default exclusions and Explorer integration](assets/screenshots/settings.png)

</details>

**Compatibility.** Version 0.3.0 targets buffered file I/O. Memory mapping is blocked on indexed handles. Renaming through those handles, unbuffered access, competing writers and byte-range locking have limitations. Index publication and changes to NTFS file length are separate operations. Read the [storage and I/O details](ntfs/README.md#random-access) before choosing a workload.

## Measure performance

**Overview** shows compression and read speeds over one, five or sixty minutes. The active average counts processing time. The peak uses samples taken while the dashboard is open. Cache hits are counted separately from worker throughput.

**Benchmark** writes temporary files in a selected folder, compares one CPU thread with the configured thread count and verifies the recovered bytes. It also measures 4 KiB offset reads and a flushed write against identical plain NTFS files. Nearby reads can hit the cache. First touches and scattered reads may be substantially slower than plain NTFS.

<details>
<summary>See sequential throughput and random-access latency</summary>

![Benchmark results comparing compression threads and four buffered access patterns on plain and indexed files](assets/screenshots/benchmark.png)

</details>

The [Hyper-V validation record](ntfs/VALIDATION.md) includes cache eviction, overlapping reads and writes, worker restart, truncation, zero-filled growth, VHDX reattachment and recovery with the driver unloaded.

## Restore and recover

Compressed data lives in the file's `:ZstdDrive.030` NTFS alternate stream. The main stream is sparse and a reparse tag identifies the format. **Never delete the tag or strip alternate streams.** Restore files before moving them outside a selected folder, changing drive letters, copying them to another filesystem or using backup software that omits streams.

- **Normal removal** — Choose **Folders → Remove → Restore and remove** for each folder. Verify the restored contents, remove the Explorer integration and disconnect the worker. Only then unload and remove the service with `fltmc.exe unload ZdFilter` and `sc.exe delete ZdFilter` in elevated guest PowerShell.
- **Worker unavailable** — Preserve the entire VHDX. Reconnect the worker or use [offline recovery](ntfs/README.md#recovery) on a copy with enough space for the restored contents. The recovery command works with the filter unloaded.
- **Coming from 0.2.x** — The [legacy virtual-drive releases](https://github.com/rainxh11/zstd-drive/releases/tag/v0.2.1) and existing Scoop manifests use the earlier architecture. Use the matching legacy tools to export and verify your `.zdrive` data first. Version 0.3.0 cannot open those containers.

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

ZstdDrive is licensed under [GPLv3](LICENSE). The Windows ZIP includes dependency and font notices. The [matching source archive](https://github.com/rainxh11/zstd-drive/releases/download/v0.3.0/ZstdDrive-0.3.0-source.zip) includes the build and test scripts.
