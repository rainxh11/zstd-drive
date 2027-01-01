# Test-sign the x64 filter and build its matching desktop controller. No installation.
[CmdletBinding()]
param(
    [string]$Out="$PSScriptRoot\..\artifacts",
    [string]$ValidatedRun
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$root=(Resolve-Path "$PSScriptRoot\..").Path
$versions=@(foreach($part in 'app','filter','wire'){
    (Select-String -LiteralPath "$PSScriptRoot\$part\Cargo.toml" -Pattern '^version = "([0-9.]+)"$').Matches.Groups[1].Value
})
if(!$versions[0] -or @($versions|Sort-Object -Unique).Count -ne 1){throw 'Mismatched package versions'}
$version=$versions[0]
if(!$ValidatedRun){
    & powershell.exe -NoProfile -File "$PSScriptRoot\sign-filter.ps1"
    if($LASTEXITCODE){throw "Driver signing failed"}
}
. "$root\scripts\dev.ps1"
if(!$ValidatedRun){
    cargo build --manifest-path "$PSScriptRoot\Cargo.toml" --locked --release
}
$name="ZstdDrive-$version-windows-x64"
$dir=(New-Item -Type Directory -Path "$Out\v$version" -Force).FullName
$stage=(New-Item -Type Directory -Path "$dir\$name").FullName
$notices=(New-Item -Type Directory -Path "$stage\notices").FullName
Copy-Item -LiteralPath "$PSScriptRoot\target\release\ZstdDrive.exe","$root\LICENSE" -Destination $stage
Copy-Item -LiteralPath "$PSScriptRoot\filter\target\release\ZdFilter.signed.sys" -Destination "$stage\ZdFilter.sys"
if($ValidatedRun){
    # Re-signing creates a different driver, and rebuilding changes the
    # embedded image. Package only the exact pair exercised in the guest.
    $log=Get-Content -LiteralPath $ValidatedRun -Raw
    $exeHash=(Get-FileHash -LiteralPath "$stage\ZstdDrive.exe").Hash
    $sysHash=(Get-FileHash -LiteralPath "$stage\ZdFilter.sys").Hash
    foreach($marker in "ZstdDrive.exe SHA256 $exeHash","Packaged SHA256 $sysHash",'WORKLOAD PASSED','Same boot verified'){
        if(!$log.Contains($marker)){throw "Missing validation evidence for $marker"}
    }
}
foreach($file in 'guest-cache.ps1','guest-test.ps1','START-HERE.md'){
    Copy-Item -LiteralPath "$PSScriptRoot\$file" -Destination $stage
}
if((Get-Item "$stage\ZstdDrive.exe").VersionInfo.ProductVersion -ne $version){throw 'Unexpected executable version'}
$images=foreach($file in 'ZstdDrive.exe','ZdFilter.sys'){
    $hash=(Get-FileHash -LiteralPath "$stage\$file").Hash
    "$hash  $file"
}
$images | Set-Content -LiteralPath "$stage\IMAGES.txt" -Encoding ascii
Copy-Item -LiteralPath "$root\ui-design-system\fonts\Geist\OFL.txt" -Destination "$notices\Geist-OFL.txt"
Copy-Item -LiteralPath "$root\ui-design-system\fonts\JetBrainsMono\OFL.txt" -Destination "$notices\JetBrainsMono-OFL.txt"
Copy-Item -LiteralPath "$root\ui-design-system\fonts\JetBrainsMono\Nerd-Fonts-LICENSE.txt" -Destination $notices
$packages=foreach($manifest in 'Cargo.toml','filter\Cargo.toml'){
    $metadata=cargo metadata --manifest-path "$PSScriptRoot\$manifest" --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json -Depth 100
    $metadata.packages | Where-Object source
}
$deps=[Text.StringBuilder]::new()
foreach($pkg in ($packages|Sort-Object name,version -Unique)){
    $null=$deps.AppendLine("===== $($pkg.name) $($pkg.version) =====").AppendLine([string]$pkg.license).AppendLine([string]$pkg.repository)
    $docs=Get-ChildItem -LiteralPath (Split-Path $pkg.manifest_path) -File | Where-Object Name -Match '^(licen[sc]e|notice|copying|copyright)([.-].*)?$'
    foreach($doc in $docs){$null=$deps.AppendLine([IO.File]::ReadAllText($doc.FullName))}
}
[IO.File]::WriteAllText("$notices\dependencies.txt",$deps.ToString())
$zip="$dir\$name.zip"
[IO.Compression.ZipFile]::CreateFromDirectory($stage,$zip,[IO.Compression.CompressionLevel]::Optimal,$true)
Get-FileHash -LiteralPath $zip
