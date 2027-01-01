# ZstdDrive 0.4.1

This x64 lab build works directly on selected local NTFS directories. It has its own Cargo workspace and executable. The 0.2.x virtual drive code, WinFsp, GPU codecs and DirectStorage are outside this build.

**Use only disposable test data in a single-user, isolated Windows 11 guest.** A tagged file needs its alternate stream to recover. Keep independent copies. Never select system folders, live virtual disks, applications, databases, the app's state directory or a folder shared with an untrusted user.

## How it works

- [ZdFilter.sys](filter/src/lib.rs) is a Rust `no_std` minifilter. It attaches manually to NTFS disk volumes. Cleanup of a modified ordinary file queues its name in driver memory when it matches a selected rule. On finding the private GUID and block tag the filter [reissues the create](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/fltkernel/nf-fltkernel-fltreissuesynchronousio) to open the reparse point, verifies its identity and attaches a [stream handle context](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/fltkernel/nf-fltkernel-fltsetstreamhandlecontext). Other tags pass through.
- [ZstdDrive.exe](app/src/main.rs) is a dashboard and command client. A short-lived elevated command applies settings over the administrator-only port and exits. The filter keeps serving data with no user process running. The driver is demand-start and the applied policy lasts until unload. Reconnect after a reboot.
- [Discovery](filter/src/jobs.rs) runs in a system thread after a folder or rule change and on **Scan now**. The filter coalesces close notifications for 800 ms and retries busy files individually. There is no periodic full scan.
- [Packing](filter/src/index.rs) evaluates independent 64 KiB blocks in parallel with [kernel Zstd](filter/src/codec.rs) at level 3. The filter calculates the exact storage cost before creating the alternate stream. It holds up to 4 MiB of encoded data and re-encodes the remaining accepted blocks in bounded batches. An incompressible candidate never receives a temporary stream. The driver verifies the committed stream against the source, flushes the recovery tag, then deallocates the unnamed stream’s data.
- Files below 64 KiB or above 1 GiB, multiple hard links, existing reparse points, and system, offline, read-only, sparse, encrypted or NTFS-compressed files are ineligible. The initial payload including its index must save more than 8 KiB. Directory reparse points are skipped. Existing private streams are never overwritten during initial compression.
- The tag and [filter altitude](https://learn.microsoft.com/windows-hardware/drivers/ifs/load-order-groups-and-altitudes-for-minifilter-drivers) are lab values. Production deployment requires assigned identifiers, a supported signed driver package and additional validation.

### Busy files

When a sharing violation, byte-range lock or mapped file prevents initial compression, [the driver](filter/src/retry.rs) schedules another attempt in RAM. The first delay is 1–2 seconds. The next windows are 2–4 seconds, 4–8 seconds and so on. The upper bound doubles to one hour. At the cap, each new delay is independently randomized between 30 and 60 minutes. This caps the scheduled delay. A long scan or a sleeping computer can delay execution further.

There is no attempt limit. Duplicate notifications keep the current backoff. **Scan now** can try an eligible file early. Success, disappearance, ineligibility and policy removal end the retry. Permission failures, restore errors and failures after creating a new stream remain visible.

The queue reserves capacity for 1,024 new close notifications and allows up to 4,096 deferred paths or 8 MiB of deferred UTF-16 names. **Overview** shows the current waiting count, total retry attempts and a warning if a retry could not be queued. Use **Scan now** after queue saturation. Unloading clears the queue. Applying the policy after a reboot discovers files again.

### Random access

[The filter](filter/src/io.rs) intercepts reads, writes and file-size changes on tagged handles. [The index](filter/src/index.rs) maps each logical block number to an alternate-stream offset, stored length and BLAKE3 digest. Each table entry occupies 48 bytes. The block number is the byte offset divided by 65,536, rounded down. A 4 KiB request starting 13 bytes before the 1 MiB boundary spans blocks 15 and 16. It touches only those blocks.

Read requests fetch and check the intersecting blocks. The driver serves cache hits from memory. Four foreground system threads serialize operations by file identity and issue NTFS I/O below the filter for misses and updates. Ordinary reads leave the file tagged.

Partial writes decode the affected edge blocks. Complete aligned blocks skip the old-data read. Updates place replacement blocks and a new index in space outside the current generation, flush them, then publish and flush the alternate checksummed header. Open selects the highest valid generation. Two 4 KiB header slots precede the data. Rewrites reuse gaps in the stream, but shrinking a file may leave unused allocated space. Identical overwrites skip publication. If the inactive table fits and does not overlap any active extent, the driver compares it with the replacement and writes only changed 4 KiB ranges. Otherwise it places a complete table in free space. A truncated final block is zeroed beyond the new EOF and unwritten blocks read as zeros.

The driver splits large requests into at most 256 KiB transfers. Commits apply per transfer. Index publication and the separate NTFS length change are not a single filesystem transaction. Keep a backup. This lab build targets ordinary buffered file I/O. It refuses section creation on indexed handles, including memory mapping. Renaming through these handles, raw reparse opens, open-by-ID, unbuffered access, competing writers and byte-range lock semantics are unsupported or unqualified. Use **Restore and remove** before applications that depend on those operations.

The original experimental `ZSTD030` tag has no block index. Use the explicit recovery command below on a backup copy with the filter unloaded, then rescan to convert the restored files. The new driver only serves the `ZDBLOCK1` format.

## Cache and extension settings

**Settings → Driver memory cache** enables or disables the cache and sets the maximum decoded payload in MiB. The default is enabled at 512 MiB (8,192 blocks). The supported range is 1–4,096 MiB. Save to apply without restarting the filter. The driver allocates paged-pool data buffers on demand. Directory metadata is additional. The meter counts valid cached blocks. Invalidated buffers can be reused, and disabling or changing the size drops the table and releases its pages.

The [cache](filter/src/cache.rs) uses [least-recently-used eviction](wire/src/cache.rs) across files, with a key containing the filter instance, NTFS file reference, random compressed-file identity and block number. A hit avoids the stream read and decompression. Consecutive misses can share one transfer. Writes invalidate intersecting pages before dispatch. Short tail pages are discarded on potential extension. Appends invalidate the file, and length changes discard affected cached ranges. A generation check prevents an in-flight miss from inserting old data after a mutation or reset. During mutations the driver conservatively skips new fills. Other files retain valid cached blocks. Restoration, volume teardown and cache reconfiguration clear cached data. Raw reparse or alternate-stream edits outside the filter are unsupported.

**Settings → Global extension rule** controls the initial scan and new files after close. Select **Compress only** to compress files matching the list, or **Exclude** to skip matches. Only one mode and one list are saved. An empty **Compress only** rule selects no files. An empty **Exclude** rule allows all otherwise eligible files. The default is **Exclude** with common precompressed formats. Separate extensions with spaces, commas or semicolons. A leading dot or `*.` is optional. Matching uses the final suffix and ignores ASCII case.

**Folders → Extension rules** applies one rule to a selected root and its subfolders. Leave **Use global rule** checked to inherit changes. Uncheck it to choose a folder-specific mode and list. Save the folder rules to apply. Removing the root removes its override. Flagged roots cannot overlap. A change triggers a rescan and leaves existing compressed files readable.

When the dashboard reads a 0.3.0 configuration with two lists, it resolves inherited folder lists first. If an include list was present, it subtracts any excluded extensions from that list. Otherwise it keeps the exclusion list. This preserves which files were eligible at migration time. Use the matching dashboard and filter together.

**Appearance** — The dashboard and its keyboard-accessible tray popup use Direct3D 11 and DirectComposition for presentation. The dashboard has a 44 DIP draggable caption and its own window controls. Its default acrylic tint is 78%, with a 90% minimum on the menu. **Save appearance** stores the opacity and reduced-transparency preference in `appearance.json` beside the folder settings. Windows contrast and transparency preferences take priority. The D3D renderer is for the GUI only. The Zstd codec remains on the CPU.

**System tray** — Closing the dashboard hides it. Click the notification icon or launch ZstdDrive again to reopen it. Right-click to view filter status, open a page, add a folder, scan or exit the dashboard. Exiting leaves the driver running. The [tray smoke test](tray-test.ps1) runs in an isolated desktop profile.

## Build on Windows

Run from the repository root in PowerShell 7 with the x64 MSVC build tools, Windows SDK 10.0.26100.0, LLVM with libclang and lld-link, and Rust for x64 MSVC. The validated compiler was Rust 1.99.1.

~~~powershell
. .\scripts\dev.ps1
cargo test --manifest-path ntfs\Cargo.toml --release --locked
cargo build --manifest-path ntfs\Cargo.toml --release --locked
.\ntfs\build-filter.ps1
.\ntfs\package.ps1
~~~

The driver script uses the extracted Microsoft.Windows.WDK.x64 10.0.26100.6584 package in `target\winfsp-lab\wdk`. For a fresh checkout, download and verify the same WDK package as in [the WDK setup instructions](../winfsp/README.md#build-from-the-repository-root) and pass its extracted directory to `-Wdk`. Only the WDK package is needed from those instructions.

The link step produces an unsigned image. The package step uses Windows SDK SignTool and a temporary non-exportable certificate to test-sign a copy, deletes the private key and rebuilds the executable with the signed bytes embedded. The signed image is also included in the ZIP. Building never installs a driver or trusted root. A standalone Cargo build without the signed image cannot perform first-time installation.

To package the exact app and signed filter from a successful run, pass the host run log to `package.ps1 -ValidatedRun <run.txt> -Out <new-output-directory>`. The script checks both image hashes and completion markers before archiving those files. A normal package build signs a fresh image.

## Automated Hyper-V run

The [cache and policy tests](guest-cache.ps1) run as part of the guest workload. The [host harness](test-hyperv.ps1) expects an already running guest named ZDrive-Tiny11 with computer name ZDRIVE-LAB, Secure Boot off, test signing enabled, no existing ZdFilter service or shell registration, and R free. It does not change boot policy. Test mode reduces the guest's boot protections. Run from the repository root in elevated Windows PowerShell 5.1.

~~~powershell
.\ntfs\test-hyperv.ps1 -Credential (Get-Credential)
~~~

The harness copies the matching signed filter, controller, VC runtime and scripts over PowerShell Direct. [The guest test](guest-test.ps1) installs the bundled test-signed filter and uses a new 2 GiB dynamic VHDX. It checks the image identity, bus, size, raw state and system/boot flags before initializing the disk. It detaches the disk, removes the test service and leaves the evidence and scratch VHDX in a unique guest directory. Host logs are under `ntfs\target\NTFS-*`. See [validation](VALIDATION.md).

## Interactive use in the guest

1. Install the complete Scoop package or extract the release ZIP in an isolated VM configured for test signing. No SDK or manual signing is required.
2. Launch **ZstdDrive** and click **Connect filter**. Approve the administrator prompt. The elevated command installs the embedded image when missing, starts the stopped service, then opens the communication port. Windows boot policy stays unchanged.
3. Add a disposable folder under **Folders**. Settings controls thread count, the global extension rule, acrylic and Explorer integration.

4. **Overview** shows logical throughput over one, five or sixty minutes. Current and peak use samples observed while the dashboard is open. Active averages divide logical bytes by time spent processing files. The cumulative payload reduction excludes filesystem metadata and includes repeated operations. **Benchmark** measures flushed writes, verified compression and a full sequential read, with three 16 MiB passes per thread count. It compares one thread with the configured count and verifies all read bytes. The offset panel measures five paired plain and indexed files, including a flushed cross-block write. Read counters include cache hits.
5. Before leaving the guest, use **Restore and remove** for every folder, disconnect the controller, and remove the Explorer verb. After confirming no tagged files remain, run `fltmc.exe unload ZdFilter` and `sc.exe delete ZdFilter` in elevated guest PowerShell. Follow [the removal guide](START-HERE.md) for the installed driver file.

The controller saves settings in %LOCALAPPDATA%\ZstdDrive\NTFS. The driver publishes counters into a read-only 4 KiB shared view once per second. The dashboard reads the mapped page with a generation check. Neither statistics nor control requests are persisted.

## Recovery

If the filter is unavailable, preserve the VHDX and its alternate streams. Never remove the tag by hand. Reconnect with the matching driver or use the independent recovery mode on a copy with ample free space and the filter unloaded.

~~~powershell
$p = Start-Process .\ZstdDrive.exe -ArgumentList '--recover','"R:\selected"' -WindowStyle Hidden -Wait -PassThru -RedirectStandardError .\recover-errors.txt
if ($p.ExitCode) { Get-Content .\recover-errors.txt }
~~~

Use `--inspect` with a file path and redirected standard output to verify a payload and report logical and allocated stream sizes without recalling it. Restore before moving a file outside a selected root, copying it to another filesystem, changing a drive letter, backing it up with a tool that omits alternate streams or uninstalling the filter. Raw reparse-point opens, open-by-ID, mapped writers, races with external changes, power loss and low-space recovery have no general guarantee. Full extraction is reserved for explicit removal and recovery. The inspection command checks all frames without writing a restored copy.
