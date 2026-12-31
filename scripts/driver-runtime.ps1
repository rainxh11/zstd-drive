# Build a private WinFsp ABI runtime from the same source shipped with the release.
[CmdletBinding()]
param([string]$Out="$PSScriptRoot\..\target\zstd-runtime")
$ErrorActionPreference='Stop'
. "$PSScriptRoot\dev.ps1"
$root=(New-Item -ItemType Directory -Path $Out).FullName
$rev='ada6de157df4fa99f5a866b6ac7af66918d6d838'
git -C "$PSScriptRoot\..\target\upstream" archive --format=zip --output="$root\source.zip" $rev
if($LASTEXITCODE){throw 'Missing pinned WinFsp source'}
[IO.Compression.ZipFile]::ExtractToDirectory("$root\source.zip",$root)
# Rust bindings pass the SDK device names. Translate only those two names
# and ignore side-by-side files and directory names entirely.
$file="$root\src\dll\sxs.c"
$source=[IO.File]::ReadAllText($file)
$start=$source.IndexOf('static INIT_ONCE FspSxsIdentInitOnce')
if($start -lt 0){throw 'Unexpected SxS implementation'}
[IO.File]::WriteAllText($file,$source.Substring(0,$start)+@"
FSP_API PWSTR FspSxsIdent(VOID) { return L""; }
PWSTR FspSxsSuffix(VOID) { return L""; }
PWSTR FspSxsAppendSuffix(PWCHAR Buffer, SIZE_T Size, PWSTR Ident)
{
    if (0 == lstrcmpiW(Ident, L"WinFsp.Disk")) Ident = L"ZstdDrive.Disk";
    if (0 == lstrcmpiW(Ident, L"WinFsp.Net")) Ident = L"ZstdDrive.Net";
    SIZE_T Bytes = (lstrlenW(Ident) + 1) * sizeof(WCHAR);
    if (Bytes > Size) return L"<INVALID>";
    memcpy(Buffer, Ident, Bytes);
    return Buffer;
}
"@)
$file="$root\src\dll\fsctl.c"
$source=[IO.File]::ReadAllText($file)
$start=$source.IndexOf('static VOID FspFsctlStartService_EnumFn')
$end=$source.IndexOf('FSP_API NTSTATUS FspFsctlStopService(VOID)')
if($start -lt 0 -or $end -le $start){throw 'Unexpected service implementation'}
[IO.File]::WriteAllText($file,$source.Substring(0,$start)+@"
FSP_API NTSTATUS FspFsctlStartService(VOID)
{
    return FspFsctlStartServiceByName(L"ZstdDrive");
}

"@ + $source.Substring($end))
Push-Location "$root\build\VStudio"
try {
    msbuild winfsp_dll.vcxproj /p:Configuration=Release /p:Platform=x64 /p:MyProductName=ZstdDrive /p:MyTargetPlatformVersion=10.0 /p:MyGitRevision=ada6de1 /v:q
    if($LASTEXITCODE){throw 'Private runtime build failed'}
    Copy-Item build\Release\winfsp-x64.dll $root
    Get-FileHash "$root\winfsp-x64.dll"
} finally { Pop-Location }
