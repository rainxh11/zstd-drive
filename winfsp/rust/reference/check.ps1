# User-mode only. The reference executable never becomes part of a Rust build.
[CmdletBinding()]
param(
    [string]$Source = "$PSScriptRoot\..\..\..\target\upstream",
    [string]$Wdk = "$PSScriptRoot\..\..\..\target\winfsp-lab\wdk"
)
$ErrorActionPreference = 'Stop'
$src = (Resolve-Path -LiteralPath $Source).Path
$inc = (Resolve-Path -LiteralPath "$Wdk\c\Include\10.0.26100.0").Path
$crate = (Resolve-Path "$PSScriptRoot\..").Path
$patch = "$crate\..\winfsp-2.2-transfer.patch"
$base = 'ada6de157df4fa99f5a866b6ac7af66918d6d838'
git -C $src apply --check --reverse $patch
if ($LASTEXITCODE) { throw 'Expected the WinFsp 2.2 transfer fix' }
$diff = @(git -C $src diff --name-only $base -- src inc opt/fsext/inc)
if ($LASTEXITCODE -or $diff.Count -ne 1 -or $diff[0] -ne 'src/sys/driver.h') {
    throw 'Unrecognized WinFsp source delta'
}
$header = git -C $src hash-object src/sys/driver.h
if ($LASTEXITCODE -or $header -ne '548e10ad87936d884e57e4d317860b95561e3eef') {
    throw 'Unexpected patched driver header'
}
. "$crate\..\..\scripts\dev.ps1"
$defs = @('/D_AMD64_','/DAMD64','/D_WIN64','/Dtry=__try','/Dexcept=__except','/Dfinally=__finally','/Dleave=__leave','/D_WIN32_WINNT=0x0A00','/DNTDDI_VERSION=0x0A00000C','/DWINVER=0x0A00','/DNDEBUG','/DUNICODE','/D_UNICODE','/DWINNT=1')
$includes = @("/I$inc\km","/I$inc\km\crt","/I$inc\shared","/I$src\src","/I$src\opt\fsext\inc","/I$src\inc")
$dir = New-Item -ItemType Directory -Force -Path "$crate\target\reference"
Push-Location $dir.FullName
try {
    # Compile the complete last routine from callbacks.c without the other
    # callbacks, which call the live Windows kernel. The source delta is pinned above.
    $callbacks=Get-Content -LiteralPath "$src\src\sys\callbacks.c" -Raw
    $start=$callbacks.LastIndexOf('VOID FspPropagateTopFlags(PIRP Irp, PIRP TopLevelIrp)')
    if ($start -lt 0) {throw 'Missing FspPropagateTopFlags'}
    $callbacks.Substring($start) | Set-Content -Encoding ascii .\propagate.h
    $includes += "/I$($dir.FullName)"
    & cl.exe /nologo /TC /kernel /GS /W3 /O1 /Gy /GL @defs @includes "$PSScriptRoot\reference.c" /link /ltcg /opt:ref /out:reference.exe
    if ($LASTEXITCODE) { throw 'Reference compilation failed' }
    $imports = dumpbin.exe /nologo /imports .\reference.exe
    if ($LASTEXITCODE -or !$imports -or $imports -match "ntoskrnl") {throw "Unexpected kernel dependency"}
    $actual = @(& .\reference.exe)
    if ($LASTEXITCODE -or !$actual.Count) { throw 'Reference execution failed' }
    $expected = @(Get-Content -LiteralPath "$PSScriptRoot\expected.txt")
    if (($expected -join '|') -cne ($actual -join '|')) {
        $actual | Set-Content -Encoding ascii .\actual.txt
        throw "Reference differs. Inspect $dir\actual.txt"
    }
    cargo test --locked --manifest-path "$crate\Cargo.toml" --test reference
    if ($LASTEXITCODE) { throw 'Rust replay failed' }
} finally { Pop-Location }
