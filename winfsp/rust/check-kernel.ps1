# Offline x64 ABI, exception and symbol checks. No signing, installation or loading.
[CmdletBinding()]
param([string]$Wdk = "$PSScriptRoot\..\..\target\winfsp-lab\wdk")
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
. "$PSScriptRoot\..\..\scripts\dev.ps1"
$env:WINFSP_WDK = (Resolve-Path -LiteralPath $Wdk).Path
$env:LIBCLANG_PATH = Split-Path (Get-Command clang.exe).Source
$nt = Join-Path $env:WINFSP_WDK 'c\Lib\10.0.26100.0\km\x64\ntoskrnl.lib'
Push-Location "$PSScriptRoot\kernel"
try {
    cargo fmt --all --check
    cargo clippy --locked --all-targets -- -D warnings
    cargo clippy --locked --all-targets --features trace -- -D warnings
    cargo clippy --locked --profile image --features image --lib -- -D warnings
    cargo test --locked
    cargo test --release --locked
    $obj = Join-Path $PWD 'target\winfsp-offline.o'
    New-Item -ItemType Directory -Force (Split-Path $obj) | Out-Null
    cargo rustc --lib --locked --release -- --emit="obj=$obj"
    if (!(Test-Path -LiteralPath $obj)) { throw 'Kernel object was not emitted' }
    $symbols = @(llvm-nm --defined-only $obj | Where-Object { $_ -match ' T guard_' } | ForEach-Object { ($_ -split ' ')[-1] })
    $unwind = (llvm-readobj --unwind $obj) -join [Environment]::NewLine
    if ($symbols.Count -lt 27) { throw 'Missing exception guards' }
    foreach ($name in $symbols) {
        $record = $unwind -split 'RuntimeFunction \{' | Where-Object { $_ -match "StartAddress: $name\s" }
        if (!$record -or $record -notmatch 'Handler: __C_specific_handler') { throw "Missing unwind handler for $name" }
    }
    $allowed = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    llvm-nm --defined-only $nt 2>$null | ForEach-Object { [void]$allowed.Add(($_ -split ' ')[-1]) }
    $externals = @(llvm-nm --undefined-only $obj | ForEach-Object { ($_ -split ' ')[-1] })
    if ('__imp_MmSystemRangeStart' -cnotin $externals -or 'MmSystemRangeStart' -cin $externals) {
        throw 'System range must be read through the imported data pointer'
    }
    $unexpected = @($externals |
        Where-Object { $_ -cnotmatch '^(_ZN|_R)' -and !$allowed.Contains($_) })
    if ($unexpected) { throw "Outside the Rust and NT kernel symbol sets: $unexpected" }
    Write-Output "Offline object checks passed for $($symbols.Count) guarded calls."
} finally {
    Pop-Location
}
