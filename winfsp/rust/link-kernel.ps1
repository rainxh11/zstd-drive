# Offline link and PE verification only. No elevation, signing or loading.
[CmdletBinding()]
param([switch]$ZstdDrive, [string]$Wdk = "$PSScriptRoot\..\..\target\winfsp-lab\wdk")
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
. "$PSScriptRoot\..\..\scripts\dev.ps1"
$env:WINFSP_WDK = (Resolve-Path -LiteralPath $Wdk).Path
$env:LIBCLANG_PATH = Split-Path (Get-Command clang.exe).Source
$km = Join-Path $env:WINFSP_WDK 'c\Lib\10.0.26100.0\km\x64'
Push-Location "$PSScriptRoot\kernel"
try {
    # Whole-program optimization removes the user-mode C++ exception
    # machinery in unused code from the prebuilt MSVC Rust core library.
    $features = if ($ZstdDrive) { "image,zstddrive" } else { "image" }
    cargo rustc --locked --profile image --features $features --lib --crate-type staticlib -- -C no-redzone=yes -C force-unwind-tables=yes
    $output = Join-Path $PWD 'target\image\winfsp-rust-check'
    $image = "$output.sys"
    $abi = @(
        'FspFsextProviderRegister', 'FspFsextProviderTransact',
        'FspPosixMapUidToSid', 'FspPosixMapSidToUid', 'FspDeleteSid',
        'FspPosixMapPermissionsToSecurityDescriptor', 'FspPosixMapSecurityDescriptorToPermissions',
        'FspPosixMapWindowsToPosixPathEx', 'FspPosixMapPosixToWindowsPathEx',
        'FspPosixDeletePath', 'FspPosixEncodeWindowsPath', 'FspPosixDecodeWindowsPath'
    )
    $symbolsToExport = @($abi | ForEach-Object { "/export:$_" })
    lld-link.exe /nologo /driver /release /integritycheck /tsaware:no /pdbaltpath:winfsp-rust-check.pdb /nodefaultlib /incremental:no /machine:x64 /subsystem:native,10.00 /entry:DriverEntry /dynamicbase /nxcompat /opt:ref /opt:icf /debug:full "/out:$image" "/pdb:$output.pdb" "/map:$output.map" @symbolsToExport target/image/winfsp_kernel.lib "$km\ntoskrnl.lib" "$km\hal.lib"
    $actual = @(llvm-readobj --coff-exports $image | ForEach-Object { if ($_ -match '^\s+Name: (\S+)') { $Matches[1] } })
    if (Compare-Object $abi $actual -CaseSensitive) { throw 'Unexpected WinFsp kernel extension ABI' }
    $headers = (llvm-readobj --file-headers $image) -join [Environment]::NewLine
    if ($headers -notmatch 'Machine: IMAGE_FILE_MACHINE_AMD64' -or
        $headers -notmatch 'Subsystem: IMAGE_SUBSYSTEM_NATIVE' -or
        $headers -notmatch 'IMAGE_DLL_CHARACTERISTICS_FORCE_INTEGRITY' -or
        $headers -notmatch 'CheckSum: 0x[1-9a-fA-F]' -or
        $headers -notmatch 'BaseRelocationTableSize: 0x[1-9a-fA-F]' -or
        $headers -notmatch 'ExceptionTableSize: 0x[1-9a-fA-F]' -or
        $headers -notmatch 'AddressOfEntryPoint: 0x[1-9a-fA-F]') { throw 'Invalid Windows driver image' }
    $imports = @(llvm-readobj --coff-imports $image)
    $modules = @($imports | ForEach-Object { if ($_ -match '^\s+Name: (.+)$') { $Matches[1] } })
    if ($modules.Count -ne 1 -or $modules[0] -ne 'ntoskrnl.exe') { throw "Unexpected import modules: $modules" }
    $symbols = @($imports | ForEach-Object { if ($_ -match '^\s+Symbol: (\S+)') { $Matches[1] } })
    foreach ($name in 'MmProbeAndLockPages','MmMapLockedPagesSpecifyCache','__C_specific_handler','IoCsqInitializeEx','IoRegisterFileSystem','CcInitializeCacheMap') {
        if ($name -cnotin $symbols) { throw "Missing kernel import $name" }
    }
    $exports = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    llvm-readobj --coff-exports "$env:SystemRoot\System32\ntoskrnl.exe" | ForEach-Object {
        if ($_ -match '^\s+Name: (.+)$') { [void]$exports.Add($Matches[1]) }
    }
    foreach ($name in ($symbols + 'IoCreateDeviceSecure')) {
        if (!$exports.Contains($name)) { throw "Missing local kernel export $name" }
    }
    $handlers = @(llvm-readobj --unwind $image | Where-Object { $_ -match '^\s+Handler:' })
    $map = Get-Content "$output.map"
    $owners = @($map | ForEach-Object {
        if ($_ -match '^\s+\w+:\w+\s+\S+\s+\w{16}\s+.*?(\S+)$') {
            ($Matches[1] -split ':')[0]
        }
    } | Sort-Object -Unique)
    if (Compare-Object @('ntoskrnl','winfsp_kernel') $owners) {
        throw "Unexpected code or data in the driver link map: $owners"
    }
    $guards = @($map | Where-Object { $_ -match '\s+guard_\w+\s+' })
    if ($guards.Count -lt 27 -or $handlers.Count -ne $guards.Count) {
        throw "Linked exception handler mismatch ($($handlers.Count) handlers for $($guards.Count) guards)"
    }
    Write-Output "Unsigned offline image, $($symbols.Count) NT imports, $($actual.Count) exports and $($guards.Count) guarded calls"
    Get-FileHash -LiteralPath $image -Algorithm SHA256
} finally {
    Pop-Location
}
