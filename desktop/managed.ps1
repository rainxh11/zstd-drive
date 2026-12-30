param([Parameter(Mandatory)][string]$Bin,[Parameter(Mandatory)][ValidatePattern('^[A-SU-Y]:$')][string]$Drive,
    [string]$Root="$env:LOCALAPPDATA\ZDriveDesktopTests")
$ErrorActionPreference='Stop'
. "$PSScriptRoot\..\scripts\host-path.ps1"
Assert-HostPath "$Root\runs\probe"
Assert-HostPath "$Root\evidence\probe"
if (Test-Path "$Drive\") {throw "Occupied drive"}
if (!$env:CARGO_TARGET_DIR -or !( [IO.Path]::IsPathFullyQualified($env:CARGO_TARGET_DIR) )) {throw 'Set CARGO_TARGET_DIR to an absolute build location.'}
$null=New-Item -ItemType Directory -Path "$Root\runs","$Root\evidence" -Force
$env:ZD_GUI_BIN=(Resolve-Path $Bin).Path
$env:ZD_GUI_FIXTURES=(Resolve-Path $Root).Path
$env:ZD_GUI_DRIVE=$Drive
Push-Location $PSScriptRoot
try {
    cargo test -p zd-control --locked --release --test managed -- --ignored --nocapture
    if($LASTEXITCODE){throw "Managed lifecycle failed. Preserve the fixture and evidence."}
} finally {
    Pop-Location
}
