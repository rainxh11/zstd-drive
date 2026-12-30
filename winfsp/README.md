# WinFsp VHDX compatibility experiment

Keep live Docker and WSL disks on native NTFS. This folder contains the [Rust x64 driver](rust/README.md), its patched WinFsp 2026 reference and the disposable guest tests. The ZstdDrive installer and Scoop package continue to use separately installed WinFsp. They never install these experimental drivers.

## Scope

I build the Rust kernel image separately and test it with the stock WinFsp user-mode library in an isolated Hyper-V guest. See the [source map](rust/MAP.md) and [Rust guest results](rust/GUEST.md). The build and results below cover the patched C baseline.

The Windows crash dump showed a bugcheck 0x1E while the virtual disk driver was expanding valid data length. The call passed through Filter Manager into WinFsp. The [maintainer's stack in WinFsp issue 651](https://github.com/winfsp/winfsp/issues/651#issuecomment-3848106659) shows a similar operation. The available symbols do not establish the exact faulting WinFsp source line in our dump.

The change addresses one concrete lifecycle error. On arrival, a read or write can carry driver context from a previous use of the I/O request packet (IRP). WinFsp uses one slot for both a request pointer and lock flags. The patch initializes that slot before propagating the current top-level flags. An internal retry enters the transfer routine directly and keeps its request. Other dispatch types and the other context slots are unchanged.

The patch targets [WinFsp v2.2](https://github.com/winfsp/winfsp/tree/ada6de157df4fa99f5a866b6ac7af66918d6d838) and is subject to [WinFsp's license](https://github.com/winfsp/winfsp/blob/ada6de157df4fa99f5a866b6ac7af66918d6d838/License.txt). Use a disposable x64 Hyper-V guest for all driver loading. A successful guest test cannot qualify a kernel driver for production.

## Build from the repository root

Use PowerShell 7, VS 2022 x64 C++ build tools, the Windows 10.0.26100 SDK and the x64 WDK headers and libraries. The commands below create a fresh build directory. The Windows SDK and Visual Studio tools are prerequisites on the build machine.

~~~powershell
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$dir = (New-Item -Type Directory "target\driver-$([guid]::NewGuid())").FullName
git clone --depth 1 --branch v2.2 https://github.com/winfsp/winfsp.git "$dir\src"
git -C "$dir\src" apply --check "$PWD\winfsp\winfsp-2.2-transfer.patch"
git -C "$dir\src" apply "$PWD\winfsp\winfsp-2.2-transfer.patch"

$version = '10.0.26100.6584'
$uri = "https://api.nuget.org/v3-flatcontainer/microsoft.windows.wdk.x64/$version/microsoft.windows.wdk.x64.$version.nupkg"
Invoke-WebRequest $uri -OutFile "$dir\wdk.zip"
if ((Get-FileHash "$dir\wdk.zip").Hash -ne 'C393D03DFB640B5C92F546B32F6770EF68CD3AAF691956E7D66D8E2C28A1B55E') {
    throw 'Unexpected WDK archive'
}
Expand-Archive "$dir\wdk.zip" "$dir\wdk"
.\winfsp\build-driver.ps1 -Source "$dir\src" -Wdk "$dir\wdk" -Out "$dir\bin"
~~~

The build runs a user-mode C test against WinFsp's actual inline accessors. It checks all 16 flag combinations, preservation of the other slots and installation of a new request. The MSVC build produces an unsigned lab driver and a matching private PDB. Save both with the build log. This small build path uses the C sources listed by the upstream kernel project and the stock WinFsp 2.2 user-mode runtime.

## Guest validation

Start from a checkpoint of an isolated Windows 11 x64 guest named `ZDRIVE-LAB` with stock WinFsp 2.2 installed. Follow Microsoft's [driver test signing guidance](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/the-testsigning-boot-configuration-option) in the guest only. Preserve the original WinFsp service name and path. Test-sign the candidate in the guest, load it from `C:\ZDriveLab\winfsp-x64.sys` using the existing idle WinFsp service and verify the running driver path and signature. Never replace the original driver file.

Place `zdrive.exe`, `zd-windows.exe`, the matching Visual C++ runtime, `test-vhdx.ps1` and `VhdWriters.cs` in `C:\ZDriveLab`. Leave guest letters X and R free. Run in an elevated Windows PowerShell session in the guest.

~~~powershell
Set-Location C:\ZDriveLab
.\test-vhdx.ps1 -Rounds 3 -MiB 256
.\test-vhdx.ps1 -Rounds 4 -MiB 256 -Writers 4
~~~

Each run creates a private 20 GiB sparse container, mounts it with Windows metadata and Mount Manager, and copies a new expandable 12 GiB VHDX onto it. Only the new, identity-checked, blank virtual disk is partitioned and formatted. The test writes NTFS files, flushes, verifies SHA-256 digests computed from input data, detaches the disk, unmounts the outer volume and runs a full offline check. Each subsequent pass reattaches both layers and rechecks all files. A final pass runs without new writes. The parallel test mixes buffered and write-through streams.

The optional `-ExerciseUpdates` workload requires `-ExpectedDriverHash` with the recorded SHA-256 of the signed guest image. It adds truncation and regrowth, a zero-gap read from another handle, randomly positioned overwrites around sector and page boundaries, mapped writes, flushes, rename and digest checks on reattachment. Its file generator passed a plain-file check. No guest result includes this option yet.

Evidence and disposable volumes remain in `C:\ZDriveLab\runs`. Save results outside the guest before reverting a checkpoint. After the run, restore the original driver path and boot settings, remove temporary test certificates and their private key, and verify the stock driver after reboot. The test never starts Docker or changes its disk location.

## C reference results on 30 December 2026

I ran the patched x64 driver version `2.2.26323.zdrive1` in an isolated Windows 11 guest. Both runs began with a 4 MiB dynamic disk.

| Workload | Files verified on final attach | Final VHDX length in bytes | Full container checks |
| --- | ---: | ---: | ---: |
| 3 rounds, 1 writer, 256 MiB each | 3 | 977,272,832 | 4 |
| 4 rounds, 4 writers, 256 MiB each | 16 | 4,433,379,328 | 5 |

Every file matched the original SHA-256 digest and all nine checks found zero orphaned chunks. The guest reported zero kernel power or bugcheck events during the test boot. After reboot I verified Secure Boot on, test signing off, temporary certificates removed and stock WinFsp 2.2.26323.ada6de1 running. These numbers cover the C driver only. I recorded [Rust driver results](rust/GUEST.md) separately. I did not use Docker or WSL for these tests.
