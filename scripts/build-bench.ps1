param($Drive='Z:',$Bin="$PSScriptRoot\..\target\release",[int]$Seed=231)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\host-path.ps1"
. "$PSScriptRoot\counters.ps1"
$root="$env:LOCALAPPDATA\ZDriveTests"
$series="$root\evidence\$([guid]::NewGuid())"
Assert-HostPath $series 3GB
"Evidence $series"
$null=New-Item -ItemType Directory $series
$repo="$series\workspace"
& "$PSScriptRoot\workspace.ps1" $repo
function Invoke-Git {
    $result=git -c core.autocrlf=false -c core.fsmonitor=false -c gc.auto=0 @args
    if($LASTEXITCODE){throw 'git failed'}
    $result
}
$commit=Invoke-Git rev-parse HEAD
cargo generate-lockfile --offline --manifest-path "$repo\Cargo.toml"
if ($LASTEXITCODE){throw 'lockfile generation failed'}
Invoke-Git init -q -b main $repo
Invoke-Git -C $repo add .
Invoke-Git -C $repo -c user.name=zd-test -c user.email=zd@example.invalid -c commit.gpgsign=false commit -qm seed
$dataset=Invoke-Git -C $repo rev-parse 'HEAD^{tree}'
$random=[Random]::new($Seed)
function Measure-Command([string]$operation,[string]$program,[string[]]$arguments){
    Assert-HostPath $trial 256MB
    if ($mounted){$null=Assert-Volume}
    $info=[Diagnostics.ProcessStartInfo]::new($program)
    $info.WorkingDirectory=$src
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $info.RedirectStandardOutput=$true
    $info.RedirectStandardError=$true
    $info.Environment['CARGO_TARGET_DIR']=$target
    foreach($arg in $arguments){$info.ArgumentList.Add($arg)}
    $watch=[Diagnostics.Stopwatch]::StartNew()
    $p=[Diagnostics.Process]::Start($info)
    $stdout=$p.StandardOutput.ReadToEndAsync()
    $stderr=$p.StandardError.ReadToEndAsync()
    while(!$p.WaitForExit(100)){
        Assert-HostPath $trial 128MB
        if ($watch.Elapsed.TotalSeconds -gt 90){throw "timeout $operation"}
        if($mounted){
            $child.Refresh()
            if($child.PrivateMemorySize64 -gt 512MB){throw 'host memory limit'}
        }
    }
    $watch.Stop()
    $stderr.Result | Set-Content "$trial\$operation.log"
    if ($p.ExitCode -or ($program -eq 'git' -and $stdout.Result)){throw "$operation failed"}
    $record[$operation]=[math]::Round($watch.Elapsed.TotalMilliseconds,3)
}
function Test-Output($expected){
    $local="$trial\program-$expected.exe"
    $file="$target\debug\scratch.exe"
    [IO.File]::Copy($file,$local)
    if ((Get-FileHash $file).Hash -ne (Get-FileHash $local).Hash -or (& $local) -ne "$expected"){throw "build output mismatch"}
}
foreach($rep in 0..5){
    foreach($condition in (@('ntfs','target','source')|Sort-Object {$random.Next()})){
        $trial="$series\$rep-$condition"
        Assert-HostPath $trial 512MB
        $null=New-Item -ItemType Directory $trial
        $mounted=$condition -ne 'ntfs'
        $src="$trial\repo"
        $target="$trial\target"
        $child=$null
        $record=[ordered]@{commit=$commit;dataset=$dataset;condition=$condition;seed=$Seed;repetition=$rep;initialized=0L;host_allocated_bytes=0L;wal_bytes=0L}
        try {
            if ($mounted){
                . "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
                Start-Fixture
                if ($condition -eq 'target'){$target="$Drive\target"}else{$src="$Drive\repo"}
            }
            Invoke-Git clone --no-local -q $repo $src
            if((Invoke-Git -C $src rev-parse 'HEAD^{tree}') -ne $dataset){throw 'tree hash mismatch'}
            $statusArgs=@('-c','core.autocrlf=false','-c','core.fsmonitor=false','status','--porcelain')
            Measure-Command first_status_ms git $statusArgs
            Measure-Command warm_status_ms git $statusArgs
            Measure-Command check_ms cargo @('check','--locked','--offline','-j','2')
            Measure-Command build_ms cargo @('build','--locked','--offline','-j','2')
            Test-Output 42
            if($mounted){$null=Assert-Volume}
            'pub fn value()->u32{22}'|Set-Content "$src\a\src\lib.rs"
            Measure-Command incremental_ms cargo @('build','--locked','--offline','-j','2')
            Test-Output 43
            if($mounted){
                $stats=Assert-Volume
                $record.wal_bytes=$stats.wal
                $record.host_allocated_bytes=$stats.allocated
                $record.initialized=$stats.logical
                $stats|ConvertTo-Json -Depth 4|Set-Content "$trial\stats.json"
            }else{
                foreach($tree in 'repo','target'){
                    $allocated=0L
                    $logical=0L
                    foreach($f in Get-ChildItem -LiteralPath "$trial\$tree" -Recurse -Force -File){
                        $allocated+=[ZDriveCounters]::Allocated($f.FullName)
                        $logical+=$f.Length
                    }
                    "$tree $logical $allocated"|Add-Content "$trial\allocations.txt"
                    if($tree -eq 'target'){$record.initialized=$logical;$record.host_allocated_bytes=$allocated}
                }
            }
            Measure-Command cleanup_ms cargo @('clean','--offline')
            if ([IO.Directory]::Exists($target)){throw 'target cleanup failed'}
            if ($mounted){Stop-Fixture|Out-Null}
            $record.verification=$true
            [pscustomobject]$record | Export-Csv -NoTypeInformation -Append "$series\build.csv"
            "$rep $condition build $($record.build_ms) incremental $($record.incremental_ms)"
        }finally{if($child -and !$child.HasExited){Stop-Fixture}}
    }
}
