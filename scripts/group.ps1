param($Bin="$PSScriptRoot\..\target\release")
$ErrorActionPreference='Stop'
. "$PSScriptRoot\host-path.ps1"
$root="$env:LOCALAPPDATA\ZDriveTests"
$out="$root\evidence\$([guid]::NewGuid())"
Assert-HostPath $out 2GB
Assert-HostPath "$root\runs"
$null=New-Item -ItemType Directory $out
$null=[IO.Directory]::CreateDirectory("$root\runs")
"Evidence $out"
$commit=git rev-parse HEAD
$random=[Random]::new(231)
foreach($rep in 0..5){
    foreach($variant in ('raw-1','raw-8','zstd-1','zstd-8' | Sort-Object {$random.Next()})){
        $mode,$width=$variant.Split('-')
        $result=& "$Bin\group.exe" $mode $width
        if ($LASTEXITCODE){throw 'write group failed'}
        $row=$result|ConvertFrom-Json
        if(!$row.verification -or $row.condition -ne $variant){throw 'invalid run'}
        $row|Add-Member -NotePropertyMembers @{commit=$commit;repetition=$rep}
        $row|Export-Csv -NoTypeInformation -Append "$out\group.csv"
    }
}
$rows=Import-Csv "$out\group.csv"
if(($rows.dataset|Sort-Object -Unique).Count -ne 1 -or $rows.Count -ne 24){throw 'inconsistent trials'}
$rows | Where-Object repetition -ne 0 | Group-Object condition | ForEach-Object {
    $t=@($_.Group.elapsed_ms | ForEach-Object {[double]$_}|Sort-Object)
    [pscustomobject]@{condition=$_.Name;min_ms=$t[0];median_ms=$t[2];max_ms=$t[4]}
}
