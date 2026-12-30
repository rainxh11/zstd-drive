param([Parameter(Mandatory)]$Archive,$PreviousArchive=$Archive,$Drive='Z:')
$ErrorActionPreference='Stop'
. "$PSScriptRoot\host-path.ps1"
$run=[guid]::NewGuid().ToString()
$base=Join-Path $env:LOCALAPPDATA "ZDriveTests\evidence\$run"
Assert-HostPath $base
$null=New-Item -ItemType Directory $base
$fixture="$base\private\fixture.zdrive"
function Test-ToolExit { if ($LASTEXITCODE) {throw "CLI error $LASTEXITCODE"} }
function Install-TestVersion ($slot,$zip){
    [IO.Compression.ZipFile]::ExtractToDirectory((Resolve-Path $zip).Path,"$base\$slot")
    $stage=(Resolve-Path -LiteralPath "$base\$slot").Path
    $manifest=Get-Content "$stage\manifest.json" -Raw|ConvertFrom-Json
    foreach($row in $manifest){
        $file=[IO.Path]::GetFullPath((Join-Path $stage $row.path))
        if(!$file.StartsWith("$stage\",[StringComparison]::OrdinalIgnoreCase)){throw 'unexpected manifest path'}
        Assert-HostPath $file 0
        if ((Get-FileHash "$base\$slot\$($row.path)").Hash -ne $row.sha256){throw 'corrupt artifact'}
    }
}
Install-TestVersion A $PreviousArchive
& "$base\A\zdrive.exe" create $fixture
Test-ToolExit
$hash=(Get-FileHash $fixture).Hash
Install-TestVersion B $Archive
if(Test-Path -LiteralPath "$base\B\ZstdDrive.exe"){
    & "$PSScriptRoot\..\desktop\package-test.ps1" -Destination "$base\B" -Root $base
}
[IO.File]::WriteAllBytes("$base\legacy.zdrive",[Convert]::FromHexString((Get-Content "$PSScriptRoot\..\fixtures\v1.hex") -join ''))
$legacyHash=(Get-FileHash "$base\legacy.zdrive").Hash
& "$base\B\recovery\zdrive.exe" check "$base\legacy.zdrive" --full 2> "$base\expected-version.log"
if(!$LASTEXITCODE -or (Get-FileHash "$base\legacy.zdrive").Hash -ne $legacyHash -or
   (Get-Content -Raw "$base\expected-version.log") -notmatch 'unsupported format'){throw 'legacy volume not preserved'}
# Use a second, populated volume for the mounted upgrade. The first must remain byte-identical.
$wrote=$false
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin "$base\A"
foreach($label in 'A','B','A'){
    $cli="$base\$label\zdrive.exe"
    $hostExe="$base\$label\zd-windows.exe"
    try {
        Start-Fixture
        if (!$wrote) {
            [IO.File]::WriteAllText("$Drive\version-a",$run)
            $wrote=$true
        } elseif($label -eq 'B'){
            if([IO.File]::ReadAllText("$Drive\version-a") -ne $run){throw 'upgrade read failed'}
            [IO.File]::WriteAllText("$Drive\version-b",$volume.uuid)
        } elseif ([IO.File]::ReadAllText("$Drive\version-b") -ne $volume.uuid){
            throw 'rollback read failed'
        }
        Stop-Fixture
    } finally { if ($child -and !$child.HasExited){Stop-Fixture} }
}
$mountedHash=(Get-FileHash $path).Hash
foreach($slot in 'B','A'){
    & "$base\$slot\recovery\zdrive.exe" check $fixture --full
    Test-ToolExit
    & "$base\$slot\zdrive.exe" create $fixture 2> "$base\expected-refusal.log"
    if(!$LASTEXITCODE){throw "reformat accepted"}
}
[IO.File]::WriteAllBytes("$base\copy.zdrive",[Convert]::FromHexString((Get-Content "$PSScriptRoot\..\fixtures\v2.hex") -join ''))
& "$base\B\recovery\zdrive.exe" export "$base\copy.zdrive" "$base\restore" | Set-Content "$base\manifest.jsonl"
Test-ToolExit
$bytes=[IO.File]::ReadAllBytes("$base\restore\Sample")
if ($bytes.Length -ne 68608 -or ($bytes[0..64511] -ne 0).Count -or ($bytes[64512..68607] -ne 25).Count){throw "export mismatch"}
foreach($slot in 'B','A'){
    $dir=Join-Path $base $slot
    Assert-HostPath $dir 0
    # Remove only known, unchanged files under this fresh extraction.
    $dirs=[Collections.Generic.HashSet[string]]::new()
    foreach($entry in (Get-Content "$dir\manifest.json" -Raw | ConvertFrom-Json)){
        $file=[IO.Path]::GetFullPath((Join-Path $dir $entry.path))
        Assert-HostPath $file 0
        if(!$file.StartsWith("$dir\",[StringComparison]::OrdinalIgnoreCase) -or (Get-FileHash -LiteralPath $file).Hash -ne $entry.sha256){throw 'unexpected package file'}
        Remove-Item -LiteralPath $file
        for($parent=[IO.Path]::GetDirectoryName($file); $parent -ne $dir; $parent=[IO.Path]::GetDirectoryName($parent)){
            $null=$dirs.Add($parent)
        }
    }
    Remove-Item -LiteralPath "$dir\manifest.json"
    foreach($folder in ($dirs | Sort-Object Length -Descending)){ [IO.Directory]::Delete($folder) }
    [IO.Directory]::Delete($dir)
}
if((Get-FileHash $path).Hash -ne $mountedHash -or (Get-FileHash $fixture).Hash -ne $hash){throw "volume changed"}
"Install, side-by-side upgrade rehearsal, rollback, export and removal passed in $base"
