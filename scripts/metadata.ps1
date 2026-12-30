param($Bin="$PSScriptRoot\..\target\debug",$Drive='Z:',[ValidateRange(8,5000000)][int]$Count=64,[int]$Seed=231)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\host-path.ps1"
. "$PSScriptRoot\counters.ps1"
$Root="$env:LOCALAPPDATA\ZDriveTests"
$series="$Root\evidence\$([guid]::NewGuid())"
Assert-HostPath $series
Assert-HostPath "$Root\runs"
$null=New-Item -Type Directory $series
"Evidence $series"
$commit=git rev-parse HEAD
$budget=1GB+36L*$Count*262144L
$disk=[IO.DriveInfo]::new([IO.Path]::GetPathRoot($Root))
$space=[long]($disk.AvailableFreeSpace-[math]::Max(10GB,$disk.TotalSize/20))
if ($space -lt $budget -or $Count*32768L -gt 2GB){
    [pscustomobject]@{commit=$commit;count=$Count;available=$space;budget=$budget;quota=2GB;status='skipped'}|ConvertTo-Json|Tee-Object "$series\skipped.json"
    return
}
# Regenerate from the same seeds during verification. Keep at most one payload in memory.
function Get-Payload([int]$i){
    $b=[byte[]]::new(($i*7919L)%32769)
    if ($i%4 -eq 0){[Random]::new($Seed+$i).NextBytes($b)}
    else{[Array]::Fill[byte]($b,[byte](65+$i%26))}
    return ,$b
}
function Confirm-Directory {
    if($mounted){
        $stats=Assert-Volume
        if (!$stats.fixture_io){throw 'Use a debug host with fixture counters'}
        $child.Refresh()
        if ($child.PrivateMemorySize64 -gt 512MB){throw 'memory limit'}
        return $stats
    }
    Assert-HostPath $folder 128MB
    if ([IO.File]::ReadAllText("$folder\identity") -ne $run){throw 'wrong NTFS run'}
}
function Add-Latencies($row,$label,$timings){
    $sorted=@($timings | Sort-Object)
    $row["$label-ms"]=($sorted | Measure-Object -Sum).Sum/1000
    foreach($pct in 50,95,99){
        $row["$label-p$pct-us"]=$sorted[[math]::Ceiling($sorted.Count*$pct/100)-1]
    }
}
$bytes=0L
$hash=[Security.Cryptography.IncrementalHash]::CreateHash('SHA256')
foreach($i in 0..($Count-1)){
    $data=Get-Payload $i
    $hash.AppendData([BitConverter]::GetBytes($data.Length))
    $hash.AppendData($data)
    $bytes+=$data.Length
}
$digest=[Convert]::ToHexString($hash.GetHashAndReset())
$hash.Dispose()
$random=[Random]::new($Seed)
foreach($rep in 0..5){
    $variants='ntfs-flat','ntfs-sharded','raw-flat','raw-sharded','zstd-flat','zstd-sharded'
    foreach($variant in ($variants | Sort-Object {$random.Next()})){
        $condition,$layout=$variant.Split('-')
        $mounted=$condition -ne 'ntfs'
        $child=$null
        $row=[ordered]@{commit=$commit;dataset=$digest;seed=$Seed;repetition=$rep;condition=$variant;count=$Count;initialized=$bytes}
        try {
            if($mounted){
                . "$PSScriptRoot\fixture.ps1" -Bin $Bin -Drive $Drive -Raw:($condition -eq 'raw') -ProfileWrites
                Start-Fixture
                $folder="$Drive\series-$run"
            }else{
                $run=[guid]::NewGuid().ToString()
                $folder="$Root\runs\$run"
                Assert-HostPath $folder (128MB+262144L*$Count)
            }
            $null=New-Item -Type Directory $folder
            if(!$mounted){[IO.File]::WriteAllText("$folder\identity",$run)}
            $row.run=$run
            $first=Confirm-Directory
            $dirs=if($layout -eq 'sharded'){8}else{1}
            $names=foreach($i in 0..($Count-1)){
                $sub=if($dirs -eq 1){$folder}else{"$folder\shard-$($i%$dirs)"}
                if($dirs -gt 1 -and $i -lt $dirs){$null=New-Item -Type Directory $sub}
                "$sub\item-$i.bin"
            }
            $watch=[Diagnostics.Stopwatch]::new()
            $times=foreach($i in 0..($Count-1)){
                if($i%64 -eq 0){$null=Confirm-Directory}
                $data=Get-Payload $i
                $watch.Restart()
                $file=[IO.File]::Open($names[$i],'CreateNew','Write')
                try{$file.Write($data);$file.Flush($true)}finally{$file.Dispose()}
                $watch.Elapsed.TotalMicroseconds
            }
            Add-Latencies $row create $times
            $after=Confirm-Directory
            $row.host_allocated_bytes=if($mounted){$after.allocated}else{($names | ForEach-Object {[ZDriveCounters]::Allocated($_)}|Measure-Object -Sum).Sum}
            $row.wal_bytes=if($mounted){$after.wal}else{0}
            $row.main_write_bytes=if($mounted){$after.fixture_io.main_write_bytes-$first.fixture_io.main_write_bytes}else{$bytes}
            $row.wal_write_bytes=if($mounted){$after.fixture_io.wal_write_bytes-$first.fixture_io.wal_write_bytes}else{0L}
            $row.host_write_bytes=$row.main_write_bytes+$row.wal_write_bytes
            $row.write_amplification=if($bytes){$row.host_write_bytes/$bytes}
            $row.container_syncs=if($mounted){$after.fixture_io.syncs-$first.fixture_io.syncs}else{$null}
            if($mounted -and ($row.wal_write_bytes -ne 0 -or !$row.main_write_bytes -or !$row.container_syncs)){throw 'Container counters not exercised'}
            $times=foreach($i in 0..($Count-1)){
                $watch.Restart()
                $length=[IO.FileInfo]::new($names[$i]).Length
                $watch.Elapsed.TotalMicroseconds
                if($length -ne (($i*7919L)%32769)){throw 'stat mismatch'}
            }
            Add-Latencies $row stat $times
            $watch.Restart()
            $entries=[IO.Directory]::GetFiles($folder,'*.bin',[IO.SearchOption]::AllDirectories)
            $row.enumeration_ms=$watch.Elapsed.TotalMilliseconds
            if ($entries.Length -ne $Count -or (Compare-Object $names $entries -CaseSensitive)){throw 'enumeration mismatch'}
            $times=foreach($i in 0..($Count-1)){
                $null=Confirm-Directory
                $name=$names[$i]
                $watch.Restart()
                [IO.File]::Move($name,"$name.new")
                $watch.Elapsed.TotalMicroseconds
            }
            Add-Latencies $row rename $times
            foreach($i in 0..($Count-1)){
                $name=$names[$i]
                $actual=[IO.File]::ReadAllBytes("$name.new")
                if([IO.File]::Exists($name) -or ![Linq.Enumerable]::SequenceEqual[byte]($actual,(Get-Payload $i))){throw 'rename mismatch'}
            }
            $times=foreach($i in 0..($Count-1)){
                $null=Confirm-Directory
                $name=$names[$i]
                $watch.Restart()
                [IO.File]::Delete("$name.new")
                $watch.Elapsed.TotalMicroseconds
            }
            Add-Latencies $row remove $times
            $row.elapsed_ms=$row['create-ms']+$row['stat-ms']+$row['rename-ms']+$row['remove-ms']+$row.enumeration_ms
            $null=Confirm-Directory
            if([IO.Directory]::GetFiles($folder,'item-*',[IO.SearchOption]::AllDirectories).Length){throw 'cleanup mismatch'}
            if($mounted){
                $row.cpu_ms=$child.TotalProcessorTime.TotalMilliseconds
                $row.working_set_peak=$child.PeakWorkingSet64
                Stop-Fixture|Out-Null
                $row.closed_after_removal=[ZDriveCounters]::Allocated($path)
            }else{$row.cpu_ms=$null;$row.working_set_peak=$null;$row.closed_after_removal=0}
            $row.verification=$true
            [pscustomobject]$row|Export-Csv -NoTypeInformation -Append "$series\metadata.csv"
            "$rep $variant verified"
        }finally{if($child -and !$child.HasExited){Stop-Fixture}}
    }
}
