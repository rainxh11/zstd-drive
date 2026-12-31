# Package already-built x64 images. Does not load, sign or install the driver.
[CmdletBinding()]
param([string]$Out="$PSScriptRoot\..\artifacts")
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$root=(Resolve-Path "$PSScriptRoot\..").Path
$versions=@(foreach($part in 'app','filter','wire'){
    (Select-String -LiteralPath "$PSScriptRoot\$part\Cargo.toml" -Pattern '^version = "([0-9.]+)"$').Matches.Groups[1].Value
})
if(!$versions[0] -or @($versions|Sort-Object -Unique).Count -ne 1){throw 'Mismatched package versions'}
$version=$versions[0]
$name="ZstdDrive-$version-windows-x64"
$dir=(New-Item -Type Directory -Path "$Out\v$version" -Force).FullName
$stage=(New-Item -Type Directory -Path "$dir\$name").FullName
$notices=(New-Item -Type Directory -Path "$stage\notices").FullName
Copy-Item -LiteralPath "$PSScriptRoot\target\release\ZstdDrive.exe","$PSScriptRoot\filter\target\release\ZdFilter.sys","$root\LICENSE" -Destination $stage
foreach($file in 'guest-driver.ps1','guest-cache.ps1','guest-test.ps1','START-HERE.md'){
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
