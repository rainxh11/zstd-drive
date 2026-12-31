param([string]$Wdk="$PSScriptRoot\..\target\winfsp-lab\wdk")
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
. "$PSScriptRoot\..\scripts\dev.ps1"
$env:ZD_WDK=(Resolve-Path $Wdk).Path
$env:LIBCLANG_PATH=Split-Path (Get-Command clang.exe).Source
$km="$env:ZD_WDK\c\Lib\10.0.26100.0\km\x64"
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
