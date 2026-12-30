param([Parameter(Mandatory)][string]$Destination,[Parameter(Mandatory)][string]$Gui)
$ErrorActionPreference='Stop'
$dest=(Resolve-Path -LiteralPath $Destination).Path
$binary=(Resolve-Path -LiteralPath $Gui).Path
if((Split-Path $binary -Leaf) -ne 'ZstdDrive.exe'){throw 'Expected ZstdDrive.exe'}
foreach($tool in 'zdrive.exe','zd-windows.exe','recovery\zdrive.exe'){
    if(!(Test-Path -LiteralPath "$dest\$tool" -PathType Leaf)){throw "Missing package tool $tool"}
}
$features=& "$dest\zdrive.exe" features | ConvertFrom-Json
if($LASTEXITCODE -or $features.format -ne 2){throw 'Expected the format 2 CLI'}
$null=New-Item -ItemType Directory "$dest\desktop-notices"
[IO.File]::Copy($binary,"$dest\ZstdDrive.exe")
[IO.File]::Copy("$PSScriptRoot\README.md","$dest\DESKTOP.md")
[IO.File]::Copy("$PSScriptRoot\Cargo.lock","$dest\desktop-notices\Cargo.lock")
[IO.File]::Copy("$PSScriptRoot\zd-gui\LICENSE-GPUI.txt","$dest\desktop-notices\LICENSE-GPUI.txt")
$fonts="$PSScriptRoot\..\ui-design-system\fonts"
[IO.File]::Copy("$fonts\Geist\OFL.txt","$dest\desktop-notices\Geist-OFL.txt")
[IO.File]::Copy("$fonts\JetBrainsMono\OFL.txt","$dest\desktop-notices\JetBrainsMono-OFL.txt")
[IO.File]::Copy("$fonts\JetBrainsMono\Nerd-Fonts-LICENSE.txt","$dest\desktop-notices\Nerd-Fonts-LICENSE.txt")
Push-Location $PSScriptRoot
try {
    $metadata=cargo metadata --format-version 1 --locked --all-features --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json -Depth 80
    if($LASTEXITCODE){throw "Cannot read desktop dependency notices"}
    $list=[Text.StringBuilder]::new()
    $null=$list.AppendLine('ZstdDrive uses GPUI 0.3.0. The text input adapts examples/input.rs by Zed Industries, Inc. under Apache-2.0.')
    foreach($p in ($metadata.packages | Where-Object source | Sort-Object name,version)){
        $null=$list.AppendLine().AppendLine("===== $($p.name) $($p.version) =====").AppendLine([string]$p.license).AppendLine([string]$p.repository)
        $dir=Split-Path -LiteralPath $p.manifest_path
        $notices=Get-ChildItem -LiteralPath $dir -File | Where-Object {$_.Name -match '^(license|licence|notice|copying|copyright)([.-].*)?$'}
        foreach($notice in $notices){
            $null=$list.AppendLine($notice.Name).AppendLine([IO.File]::ReadAllText($notice.FullName))
        }
    }
    [IO.File]::WriteAllText("$dest\desktop-notices\dependencies.txt",$list.ToString())
} finally { Pop-Location }
# The caller hashes the entire staging directory after this extension returns.
