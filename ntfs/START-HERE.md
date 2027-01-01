# ZstdDrive 0.4.1 for Windows x64

> This is an experimental, test-signed lab driver. The isolated VHDX checks do not establish production safety. Keep all data disposable. The 0.3.3 controller and driver use a different protocol.

## Connect the filter

1. Use a disposable Windows 11 x64 VM with an NTFS scratch disk and independent backups. Windows must already permit test-signed drivers. The app does not change Secure Boot, test signing or trusted roots.
2. Extract the matching 0.4.1 lab ZIP. If needed, install the x64 Visual C++ v14 runtime.
3. Launch **ZstdDrive** and click **Connect filter**. Approve the Windows administrator prompt. The setup command installs the embedded test-signed minifilter if it is missing, starts it if stopped, then connects. No SDK, manual signing or setup script is needed.
4. Choose **Folders → Add folder** and select disposable test files. Use **Settings** for compression threads, the cache and Explorer integration. Windows can request elevation to apply a policy. The driver keeps running after you exit the dashboard. After a reboot, click **Connect filter** again.

Busy files retry automatically after 1–2 seconds, then 2–4 seconds, then 4–8 seconds. The randomized delay grows to a maximum of one hour. Check **Overview** for pending files. **Scan now** can try them earlier.

Windows may reject a test signature. If that happens, use a test VM with Secure Boot off and test signing enabled, then reboot the guest. Those settings reduce boot protection. Do not weaken the host's protections. This is not a Microsoft production-signed driver.

## Upgrade and removal

Before upgrading from an earlier version, use **Restore and remove** on every selected folder. Verify the restored files. Remove the Explorer integration, disconnect the previous controller, and exit from the tray. If you previously installed the driver manually, remove that service before using automatic setup.

The application creates a demand-start service named `ZdFilter` and places its bundled image at `%SystemRoot%\System32\drivers\ZdFilter.sys`. Once you have restored all files, unload and delete the ZstdDrive service from an elevated guest console. Skip the unload step if the filter is stopped.

~~~powershell
fltmc.exe unload ZdFilter
sc.exe delete ZdFilter
~~~

After successful removal, delete the installed driver file only if it matches the ZdFilter.sys hash in this package's IMAGES.txt. Do not delete another installation's driver.

## Recovery

Tagged files require the loaded filter on their NTFS volume. You can exit the dashboard. Do not remove the reparse tag, strip alternate streams or copy placeholders outside the managed folders. Memory mapping is unsupported. If the driver is unavailable, preserve the original VHDX, unload the filter and run recovery on a copy with sufficient space.

~~~powershell
$p = Start-Process .\ZstdDrive.exe -ArgumentList '--recover','"R:\selected"' -WindowStyle Hidden -Wait -PassThru -RedirectStandardError .\recover-errors.txt
if ($p.ExitCode) { Get-Content .\recover-errors.txt }
~~~

Replace the example path with your folder. This build targets ordinary buffered I/O on files from 64 KiB through 1 GiB. Restore files before using software that needs memory mapping, renaming through indexed handles or unbuffered access.
