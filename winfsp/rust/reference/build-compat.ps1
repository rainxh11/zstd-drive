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
$src=@($files|Where-Object {$_ -notin 'tst/winfsp-tests/winfsp-tests.c','tst/winfsp-tests/timeout-test.c'}|ForEach-Object {Join-Path $root $_})
$lib=(Resolve-Path -LiteralPath "$Sdk\lib\winfsp-x64.lib").Path
$src+=Join-Path $PSScriptRoot 'compat-extra.c'
$out=New-Item -ItemType Directory -Force "$PSScriptRoot\..\..\..\target\winfsp-lab\rust-compat"
Push-Location $out
try {
    # The upstream execution cases extract this tiny process from RCDATA into
    # the disposable filesystem. Build it from the pinned source for x64.
    $helper="$root\tst\winfsp-tests\helper"
    cl.exe /nologo /O2 /DUNICODE /D_UNICODE "$helper\winfsp-tests-helper.c" /Fe:winfsp-tests-helper-x64.exe /link /nodefaultlib /entry:wmainCRTStartup /subsystem:console kernel32.lib shell32.lib
    $resource=Get-Content "$helper\winfsp-tests-helper.rc" | Where-Object {$_ -match '^winfsp-tests-helper-x64\.exe RCDATA '}
    if(!$resource){throw 'Missing x64 helper resource'}
    Set-Content -LiteralPath .\helper.rc -Value $resource -Encoding ascii
    rc.exe /nologo helper.rc
    # Log the worker's actual Win32 status. The assertion runs on a different
    # thread, whose last error cannot diagnose cancellation of the worker.
    $timeout=Get-Content -LiteralPath "$root\tst\winfsp-tests\timeout-test.c" -Raw
    $readCode='GetExitCodeThread(Thread, &ExitCode);'
    if(!$timeout.Contains($readCode)){throw 'Missing timeout worker result'}
    $source=$timeout.Replace($readCode,$readCode+' fprintf(stderr, "worker exit=%lu\n", ExitCode);')
    [IO.File]::WriteAllText("$out\timeout-test.c","#include <stdio.h>" + [Environment]::NewLine + $source)
    $src+="$out\timeout-test.c"
    # Split the two local MEMFS providers without changing upstream assertions.
    $main=Get-Content -LiteralPath "$root\tst\winfsp-tests\winfsp-tests.c" -Raw
    $anchor='    DisableBackupRestorePrivileges();'
    $suite='    TESTSUITE(wsl_tests);'
    if(!$main.Contains($suite)){throw 'Missing suite registration'}
    $main=$main.Replace($suite,$suite+[Environment]::NewLine+'    TESTSUITE(extra_tests);')
    if(!$main.Contains($anchor)){throw 'Unknown upstream test runner'}
    $select=@'
    if (getenv("ZDRIVE_MEMFS_DISK_ONLY")) WinFspNetTests = 0;
    if (getenv("ZDRIVE_MEMFS_NET_ONLY")) WinFspDiskTests = 0;
    fprintf(stderr, "MEMFS providers disk=%d net=%d\n", WinFspDiskTests, WinFspNetTests);
    fflush(stderr);
    if (!WinFspDiskTests && !WinFspNetTests) return 2;
'@
    [IO.File]::WriteAllText("$out\winfsp-tests.c","#include <stdlib.h>\n#include <stdio.h>".Replace('\n',[Environment]::NewLine) + [Environment]::NewLine + $main.Replace($anchor,$select + [Environment]::NewLine + $anchor))
    cl.exe /nologo /MP4 /O2 /EHsc /MT /DUNICODE /D_UNICODE /D__func__=__FUNCTION__ /DNDEBUG /D_CONSOLE /I"$root\tst\winfsp-tests" /I"$root\tst\memfs" /I"$root\src" /I"$root\inc" /I"$root\ext" @src winfsp-tests.c /Fe:winfsp-tests-x64.exe /link /incremental:no helper.res ntdll.lib netapi32.lib dbghelp.lib advapi32.lib user32.lib shell32.lib ole32.lib shlwapi.lib $lib
    Get-FileHash -LiteralPath .\winfsp-tests-x64.exe -Algorithm SHA256
} finally {Pop-Location}
