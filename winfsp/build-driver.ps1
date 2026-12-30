[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Source,
    [Parameter(Mandatory)][string]$Wdk,
    [Parameter(Mandatory)][string]$Out
)
$ErrorActionPreference='Stop'
$src=(Resolve-Path -LiteralPath $Source).Path
$wdkRoot=(Resolve-Path -LiteralPath $Wdk).Path
$patch=Join-Path $PSScriptRoot 'winfsp-2.2-transfer.patch'
$upstream='ada6de157df4fa99f5a866b6ac7af66918d6d838'
if((git -C $src rev-parse --show-toplevel) -replace '/', '\' -ne $src -or
   (git -C $src rev-parse 'v2.2^{commit}') -ne $upstream){
    throw 'Use a WinFsp checkout with the pinned v2.2 tag.'
}
git -C $src apply --check --reverse $patch
if($LASTEXITCODE){throw 'Apply the transfer patch to WinFsp v2.2 before building.'}
$target=(New-Item -ItemType Directory -Force -Path $Out).FullName
. "$PSScriptRoot\..\scripts\dev.ps1"
$kit='10.0.26100.0'
$inc="$wdkRoot\c\Include\$kit"
$lib="$wdkRoot\c\Lib\$kit\km\x64"
$project="$src\build\VStudio"
[xml]$proj=Get-Content -LiteralPath "$project\winfsp_sys.vcxproj" -Raw
$files=@($proj.Project.ItemGroup.ClCompile | Where-Object Include | ForEach-Object {
    (Resolve-Path -LiteralPath "$project\$($_.Include)").Path
})
if(!$files.Count -or !(Test-Path "$inc\km\ntifs.h")){throw 'Expected WinFsp v2.2 and Microsoft.Windows.WDK.x64'}
Push-Location $target
try {
    $defs=@('/D_AMD64_','/DAMD64','/D_WIN64','/Dtry=__try','/Dexcept=__except','/Dfinally=__finally','/Dleave=__leave','/D_WIN32_WINNT=0x0A00','/DNTDDI_VERSION=0x0A00000C','/DWINVER=0x0A00','/DNDEBUG','/DUNICODE','/D_UNICODE','/DWINNT=1')
    $includes=@("/I$inc\km","/I$inc\km\crt","/I$inc\shared","/I$src\src","/I$src\opt\fsext\inc","/I$src\inc")
    & cl.exe /nologo /TC /kernel /GS /W3 /O1 /Gy @defs @includes "$PSScriptRoot\transfer-test.c" /link /opt:ref /out:transfer-test.exe
    if($LASTEXITCODE){throw 'Transfer context test compilation failed'}
    & .\transfer-test.exe
    if($LASTEXITCODE){throw "Transfer context test failed ($LASTEXITCODE)"}
    & cl.exe /nologo /c /TC /kernel /Zl /GS /guard:cf /O2 /Oi /Gy /Zi /W3 /MP4 /FC /Fd:compile.pdb @defs @includes @files
    if($LASTEXITCODE){throw 'Driver compilation failed'}
    $objects=@($files|ForEach-Object { [IO.Path]::GetFileNameWithoutExtension($_)+'.obj' })
    & rc.exe /nologo /d MyVersionWithCommas=2,2,26323,1 /d MyFullVersion=2.2.26323.zdrive1 /d MyProductName=WinFsp /d MyProductFileName=winfsp /d MyProductVersion=2026 /d 'MyCompanyName=ZstdDrive Lab' /d 'MyDescription=WinFsp VHDX test build' /d 'MyCopyright=2015-2026 Bill Zissimopoulos' /fo version.res "$src\src\sys\version.rc"
    if($LASTEXITCODE){throw 'Driver resource compilation failed'}
    & link.exe /nologo /machine:x64 /driver /kernel /subsystem:native,10.00 /entry:GsDriverEntry /nodefaultlib /incremental:no /opt:ref /opt:icf /debug:full /guard:cf /dynamicbase /nxcompat /integritycheck /release /pdb:winfsp-x64.pdb /pdbaltpath:winfsp-x64.pdb /out:winfsp-x64.sys "/libpath:$lib" @objects version.res ntoskrnl.lib hal.lib wmilib.lib cng.lib wdmsec.lib BufferOverflowFastFailK.lib
    if($LASTEXITCODE){throw 'Driver link failed'}
    Get-FileHash .\winfsp-x64.sys
} finally { Pop-Location }
