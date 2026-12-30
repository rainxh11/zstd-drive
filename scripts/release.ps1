# Run in PowerShell 7 after building the host, GPU workers and desktop app.
[CmdletBinding()]
param(
    [string]$Bin="$PSScriptRoot\..\target\release",
    [string]$Gui="$PSScriptRoot\..\desktop\target\release\ZstdDrive.exe",
    [string]$Out="$PSScriptRoot\..\artifacts"
)
$ErrorActionPreference='Stop'
function Get-PackageVersion($toml){
    $match=Select-String -LiteralPath $toml -Pattern '^version = "(\d+\.\d+\.\d+)"$' | Select-Object -First 1
    if(!$match){throw "No release version in $toml"}
    $match.Matches[0].Groups[1].Value
}
$version=Get-PackageVersion "$PSScriptRoot\..\Cargo.toml"
if($version -ne (Get-PackageVersion "$PSScriptRoot\..\desktop\zd-gui\Cargo.toml")){throw 'Desktop and CLI versions differ'}
$dir=(New-Item -ItemType Directory -Path "$Out\v$version").FullName
$zip=& "$PSScriptRoot\package.ps1" -Bin $Bin -Gui $Gui -Out $dir -Version $version -Gpu
$setup=Join-Path $dir "ZstdDrive-$version-setup.exe"
& "$PSScriptRoot\..\installer\Build-Setup.ps1" -Archive $zip -Out $setup | Out-Host
$upstream=Join-Path $dir 'WinFsp-2.2-source.zip'
git -C "$PSScriptRoot\..\target\upstream" archive --format=zip --prefix=winfsp-2.2/ --output=$upstream ada6de157df4fa99f5a866b6ac7af66918d6d838
if($LASTEXITCODE){throw 'Missing pinned WinFsp source checkout'}
$checksums=foreach($path in $zip,$setup,$upstream){
    $hash=(Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    $hash | Set-Content -LiteralPath "$path.sha256" -Encoding ascii
    "$hash  $([IO.Path]::GetFileName($path))"
}
$checksums | Set-Content -LiteralPath "$dir\SHA256SUMS.txt" -Encoding ascii
$checksums
