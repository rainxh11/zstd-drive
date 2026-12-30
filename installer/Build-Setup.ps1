[CmdletBinding()]
param([Parameter(Mandatory)][string]$Archive,[Parameter(Mandatory)][string]$Out)
$ErrorActionPreference='Stop'
$inputPath=(Resolve-Path -LiteralPath $Archive).Path
$destination=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
if(Test-Path -LiteralPath $destination){throw 'Output file already exists'}
$oldArchive=$env:ZDRIVE_SETUP_ARCHIVE
$oldHash=$env:ZDRIVE_SETUP_SHA256
Push-Location "$PSScriptRoot\..\desktop"
try {
    $env:ZDRIVE_SETUP_ARCHIVE=$inputPath
    $env:ZDRIVE_SETUP_SHA256=(Get-FileHash -LiteralPath $inputPath).Hash.ToLowerInvariant()
    cargo build --release --locked -p zd-gui --features setup --bin ZstdDriveSetup
    if($LASTEXITCODE){throw 'Setup build failed'}
    $target=(cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json).target_directory
    $exe=Join-Path $target 'release\ZstdDriveSetup.exe'
    $verify=Start-Process -FilePath $exe -ArgumentList '--verify' -WindowStyle Hidden -Wait -PassThru -RedirectStandardError "$target\verify-setup.log"
    if($verify.ExitCode){throw "Setup verification failed. $(Get-Content -Raw "$target\verify-setup.log")"}
    [IO.File]::Copy($exe,$destination)
    $destination
} finally {
    $env:ZDRIVE_SETUP_ARCHIVE=$oldArchive
    $env:ZDRIVE_SETUP_SHA256=$oldHash
    Pop-Location
}
