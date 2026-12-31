# ZstdDrive 0.3.2 for Windows x64

ZstdDrive compresses files in selected NTFS folders. The desktop app, elevated worker and Rust minifilter belong together. This package cannot open a legacy `.zdrive` container.

**Test VM only.** Use a disposable, single-user Windows 11 x64 Hyper-V guest named `ZDRIVE-LAB` and a separate NTFS scratch disk. Keep independent backups. The driver is unsigned in the ZIP and uses experimental identifiers. The guest must already have Secure Boot off and test signing enabled. These settings reduce protection. The scripts do not change them. Do not load the driver on your host.

## Upgrade from an earlier 0.3.x version

Restore your test folders and remove the old service using the removal steps below before installing in a fresh directory. Use the new worker and dashboard together. Existing two-list policies are converted to a single effective rule.

## Start in the guest

1. Compare the ZIP hash with the release's SHA256SUMS.txt before extracting. Extract into a new administrator-controlled directory. Keep the files together.
2. Install the x64 Visual C++ v14 runtime if needed. Copy the matching x64 Windows SDK `signtool.exe` and `mssign32.dll` from the SDK bin directory into the extracted directory. Those Microsoft files are not bundled.
3. From that directory in elevated Windows PowerShell 5.1, verify the hashes in `IMAGES.txt`. Then run the following commands.

~~~powershell
Get-FileHash .\ZstdDrive.exe, .\ZdFilter.sys
.\guest-driver.ps1 -ExpectedHash ((Get-FileHash .\ZdFilter.sys).Hash)
.\ZstdDrive.exe
~~~

The installer signs the guest copy of the image, temporarily trusts its certificate, creates the demand-start ZdFilter service and loads it. It removes the temporary certificate and private key. Keep the original ZIP for a fresh unsigned copy.

4. Choose **Connect filter** and approve the worker prompt. In **Folders**, choose **Add folder** and select disposable test data. The worker scans existing files and processes eligible new files after writes. Use **Settings → Acrylic opacity** to adjust the background or switch to a solid color. Closing the window hides the dashboard in the notification area. Right-click its icon for shortcuts or **Exit ZstdDrive**. Exiting leaves the worker running. After reboot, load the installed filter with `fltmc.exe load ZdFilter` and reconnect the worker.
5. **Settings** controls the shared cache, compression threads, global extensions and Explorer integration. Choose **Compress only** or **Exclude**. Use **Folders → Extension rules** to override the global rule for a selected root. **Benchmark** writes, verifies and removes temporary files.

## Restore before removal

Ordinary access requires both the filter and the worker. The compressed data lives in the file's NTFS alternate stream. Removing the tag, losing the stream or copying a placeholder with a tool that ignores streams can destroy data. Restore before moving files out of a root, changing drive letters, using memory-mapped access or uninstalling.

Use **Restore and remove** on every root and check the restored contents. Remove the Explorer integration and disconnect the worker. Only after confirming no tagged files remain, run these commands in elevated guest PowerShell.

~~~powershell
fltmc.exe unload ZdFilter
sc.exe delete ZdFilter
~~~

If normal access fails, preserve the entire VHDX. Stop the worker and run recovery on a copy with enough free space. This mode works with the driver unloaded.

~~~powershell
$p = Start-Process .\ZstdDrive.exe -ArgumentList '--recover','"R:\selected"' -WindowStyle Hidden -Wait -PassThru -RedirectStandardError .\recover-errors.txt
if ($p.ExitCode) { Get-Content .\recover-errors.txt }
~~~

Replace the sample path with your folder. See the [versioned guide](https://github.com/rainxh11/zstd-drive/blob/v0.3.2/ntfs/README.md) for I/O limits and the [validation record](https://github.com/rainxh11/zstd-drive/blob/v0.3.2/ntfs/VALIDATION.md) for tested workloads. The guest test scripts are for a separate clean extraction with an unused R drive letter and no installed filter.
