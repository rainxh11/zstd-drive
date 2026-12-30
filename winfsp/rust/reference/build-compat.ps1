# Build only the upstream user-mode MEMFS test program. Do not run it here.
[CmdletBinding()]
param(
    [string]$Source="$PSScriptRoot\..\..\..\target\upstream",
    [string]$Sdk="${env:ProgramFiles(x86)}\WinFsp"
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
. "$PSScriptRoot\..\..\..\scripts\dev.ps1"
$root=(Resolve-Path -LiteralPath $Source).Path
$base='ada6de157df4fa99f5a866b6ac7af66918d6d838'
$files=@('ext/tlib/testsuite.c','tst/memfs/memfs.cpp') + @(git -C $root ls-tree -r --name-only $base -- tst/winfsp-tests | Where-Object {$_ -match '^tst/winfsp-tests/[^/]+\.c$'})
git -C $root diff --exit-code $base -- tst/winfsp-tests tst/memfs ext/tlib inc src/dll
$src=@($files|Where-Object {$_ -ne 'tst/winfsp-tests/winfsp-tests.c'}|ForEach-Object {Join-Path $root $_})
$lib=(Resolve-Path -LiteralPath "$Sdk\lib\winfsp-x64.lib").Path
$out=New-Item -ItemType Directory -Force "$PSScriptRoot\..\..\..\target\winfsp-lab\rust-compat"
Push-Location $out
try {
    # Split the two local MEMFS providers without modifying upstream test bodies.
    $main=Get-Content -LiteralPath "$root\tst\winfsp-tests\winfsp-tests.c" -Raw
    $anchor='    DisableBackupRestorePrivileges();'
    if(!$main.Contains($anchor)){throw 'Unknown upstream test runner'}
    $select=@'
    if (getenv("ZDRIVE_MEMFS_DISK_ONLY")) WinFspNetTests = 0;
    if (getenv("ZDRIVE_MEMFS_NET_ONLY")) WinFspDiskTests = 0;
    fprintf(stderr, "MEMFS providers disk=%d net=%d\n", WinFspDiskTests, WinFspNetTests);
    fflush(stderr);
    if (!WinFspDiskTests && !WinFspNetTests) return 2;
'@
    [IO.File]::WriteAllText("$out\winfsp-tests.c","#include <stdlib.h>\n#include <stdio.h>".Replace('\n',[Environment]::NewLine) + [Environment]::NewLine + $main.Replace($anchor,$select + [Environment]::NewLine + $anchor))
    cl.exe /nologo /MP4 /O2 /EHsc /MT /DUNICODE /D_UNICODE /D__func__=__FUNCTION__ /DNDEBUG /D_CONSOLE /I"$root\tst\winfsp-tests" /I"$root\tst\memfs" /I"$root\src" /I"$root\inc" /I"$root\ext" @src winfsp-tests.c /Fe:winfsp-tests-x64.exe /link /incremental:no ntdll.lib netapi32.lib dbghelp.lib advapi32.lib user32.lib shell32.lib ole32.lib shlwapi.lib $lib
    Get-FileHash -LiteralPath .\winfsp-tests-x64.exe -Algorithm SHA256
} finally {Pop-Location}
