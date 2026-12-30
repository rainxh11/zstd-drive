param([Parameter(Mandatory)]$Base)
. "$PSScriptRoot\dev.ps1"
$env:CARGO_TARGET_DIR="$Base\cargo"
$bin="$Base\cargo\release"
foreach($mode in @("cpu","directstorage","compute","both")){
    $flags=@(switch($mode){"cpu"{"--no-default-features"}"both"{"--all-features"}default{"--features";$mode}})
    cargo build --workspace --locked --release @flags *> "$base/build-$mode.log"
    if($LASTEXITCODE){throw "build $mode"}
    if($mode -eq "cpu"){
        $null=New-Item -ItemType Directory -Force "$base\cpu\release"
        Copy-Item "$bin\zdrive.exe","$bin\zd-windows.exe" "$base\cpu\release"
        [IO.File]::WriteAllBytes("$base\cpu\copy.zdrive",[Convert]::FromHexString((Get-Content fixtures/v2.hex) -join ''))
        & "$base\cpu\release\zdrive.exe" check "$base\cpu\copy.zdrive" --full
        if($LASTEXITCODE){throw 'CPU check'}
    }
    $report=& "$bin/zdrive.exe" benchmark --drive C: | Tee-Object "$base/verified-$mode.json" | ConvertFrom-Json
    if($LASTEXITCODE){throw 'benchmark'}
    $ok=($report.rows|Where-Object mib_s).Count
    "$mode verified $ok paths"
    if ($ok -ne @{cpu=2;directstorage=5;compute=3;both=6}[$mode]) {throw "Incomplete results on $mode, see verified-$mode.json"}
}
& "$PSScriptRoot\gpu-mount.ps1" -Bin $bin -CpuBin "$base\cpu\release" *> "$base/latest-mount.log"
Get-Content "$base/latest-mount.log" |Select-String '"batches"|"frames"|"active"'
