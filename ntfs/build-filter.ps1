param([string]$Wdk="$PSScriptRoot\..\target\winfsp-lab\wdk")
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
. "$PSScriptRoot\..\scripts\dev.ps1"
$env:ZD_WDK=(Resolve-Path $Wdk).Path
$env:LIBCLANG_PATH=Split-Path (Get-Command clang.exe).Source
$km="$env:ZD_WDK\c\Lib\10.0.26100.0\km\x64"
# Compile the exact upstream sources pinned by the app's Cargo.lock, without
# linking a user-mode CRT, dynamically allocated contexts, threads or assembly.
$metadata=cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc --manifest-path "$PSScriptRoot\Cargo.toml" | ConvertFrom-Json
$sys=@($metadata.packages | Where-Object name -eq 'zstd-sys')
if($sys.Count -ne 1){throw 'Expected a single locked zstd-sys source'}
$lib=Join-Path (Split-Path $sys[0].manifest_path) 'zstd\lib'
$env:ZD_ZSTD=(New-Item -ItemType Directory -Force "$PSScriptRoot\filter\target\zstd-$($sys[0].version)").FullName
$sources=Get-ChildItem "$lib\common\*.c","$lib\compress\*.c","$lib\decompress\*.c" | Where-Object Name -notin 'pool.c','threading.c','zstdmt_compress.c'
$flags='/nologo','/c','/O2','/Gy','/Gw','/Zl','/GS-','/DNDEBUG','/DZSTD_DISABLE_ASM','/DDYNAMIC_BMI2=0','/DZSTD_LEGACY_SUPPORT=0','/DZSTD_NO_TRACE','/DZSTD_HEAPMODE=1',"/FI$PSScriptRoot\filter\kernel.h","/I$lib","/I$lib\common"
$objects=foreach($src in $sources){
    $obj=Join-Path $env:ZD_ZSTD ($src.BaseName+'.obj')
    if(!(Test-Path $obj) -or (Get-Item $obj).LastWriteTime -lt (Get-Item "$PSScriptRoot\filter\kernel.h","$PSScriptRoot\build-filter.ps1",$src.FullName | Sort-Object LastWriteTime -Descending | Select-Object -First 1).LastWriteTime){
        clang-cl.exe @flags "/Fo$obj" $src.FullName | Out-Host
    }
    $obj
}
$inc="$env:ZD_WDK\c\Include\10.0.26100.0"
$bridge="$env:ZD_ZSTD\bridge.obj"
clang-cl.exe /nologo /clang:-Wno-ignored-pragma-intrinsic /clang:-Wno-sizeof-array-div /c /O2 /Gy /Zl /GS- /D_AMD64_ /DAMD64 /D_WIN64 /DNTDDI_VERSION=0x0A00000C /D_WIN32_WINNT=0x0A00 "/I$inc\km" "/I$inc\shared" "/I$inc\km\crt" "/Fo$bridge" "$PSScriptRoot\filter\bridge.c"
$objects+=$bridge
llvm-lib.exe "/out:$env:ZD_ZSTD\zd_zstd.lib" @objects
Push-Location "$PSScriptRoot\filter"
try {
    cargo rustc --locked --release --lib --crate-type staticlib -- -C no-redzone=yes -C force-unwind-tables=yes
    $out="$PWD\target\release\ZdFilter"
    lld-link.exe /nologo /driver /release /integritycheck /tsaware:no /nodefaultlib /incremental:no /machine:x64 /subsystem:native,10.00 /entry:DriverEntry /dynamicbase /nxcompat /opt:ref /opt:icf /debug:full "/out:$out.sys" "/pdb:$out.pdb" /pdbaltpath:ZdFilter.pdb "/map:$out.map" target/release/zd_filter.lib "$km\ntoskrnl.lib" "$km\fltMgr.lib"
    $imports=llvm-readobj --coff-imports "$out.sys"
    $modules=@($imports | ForEach-Object {if($_ -match '^\s+Name: (.+)$'){$Matches[1]}})
    if(Compare-Object @('ntoskrnl.exe','fltMgr.sys') $modules){throw "Unexpected imports $modules"}
    $headers=llvm-readobj --file-headers "$out.sys" | Out-String
    foreach($required in 'IMAGE_FILE_MACHINE_AMD64','IMAGE_SUBSYSTEM_NATIVE','IMAGE_DLL_CHARACTERISTICS_FORCE_INTEGRITY','CheckSum: 0x[1-9a-fA-F]','ExceptionTableSize: 0x[1-9a-fA-F]'){
        if($headers -notmatch $required){throw "Missing $required"}
    }
    Get-FileHash "$out.sys"
} finally {Pop-Location}
