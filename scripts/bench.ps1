param($Bin="$PSScriptRoot\..\target\release",$Drive='Z:',[ValidateRange(1,4096)]$Count=128,[int]$Seed=231,[switch]$Sweep)
$ErrorActionPreference='Stop'
$Bin=(Resolve-Path $Bin).Path
. "$PSScriptRoot\host-path.ps1"
. "$PSScriptRoot\counters.ps1"
$Root="$env:LOCALAPPDATA\ZDriveTests"
$series=[guid]::NewGuid().ToString()
$out="$Root\evidence\$series"
$disk=[IO.DriveInfo]::new([IO.Path]::GetPathRoot($Root))
if ($disk.AvailableFreeSpace -lt ([math]::Max(10GB,$disk.TotalSize/20)+1GB+36*$Count*262144L)){throw 'dataset exceeds reserve'}
Assert-HostPath $out
Assert-HostPath "$Root\runs"
$null=New-Item -ItemType Directory $out
"Evidence $out"
$random=[Random]::new($Seed)
$commit=git rev-parse HEAD
$sdk='C:\Program Files (x86)\WinFsp'
$pass="$PSScriptRoot\..\target\pass.exe"
if (!$Sweep -and !(Test-Path $pass)) {
    . "$PSScriptRoot\dev.ps1"
    cl /nologo /O2 /DUNICODE /D_UNICODE /I "$sdk\inc" /I "$sdk\samples\passthrough" "$PSScriptRoot\passthrough.c" "$sdk\lib\winfsp-x64.lib" advapi32.lib delayimp.lib /Fo:target\pass.obj /Fe:target\pass.exe /link /delayload:winfsp-x64.dll
    if($LASTEXITCODE){throw 'passthrough sample build'}
}
$variants=if($Sweep){@('16KiB-3','64KiB-3','128KiB-3','256KiB-3','64KiB-1','64KiB-6')}else{@('ntfs','compressed','pass','raw','zstd','direct')}
for($rep=0;$rep -le 5;$rep++){
    foreach($variant in ($variants|Sort-Object {$random.Next()})){
        $chunk='64KiB'
        $level=3
        $condition=$variant
        if($Sweep){
            $chunk,$level=$variant.Split('-')
            $condition='zstd'
        }
        $child=$null
        $uuid=[guid]::NewGuid().ToString()
        $dir="$Root\runs\$uuid"
        Assert-HostPath $dir (128MB+$Count*262144L)
        $back=$dir
        $mounted=$condition -in 'raw','zstd'
        $sample=$condition -eq 'pass'
        $cpu=$null
        $peakPrivate=0L
        $peakWorking=0L
        $live=$null
        try{
            if($mounted){
                . "$PSScriptRoot\fixture.ps1" -Bin $Bin -Drive $Drive -Root $Root -Chunk $chunk -Level $level -Raw:($condition -eq 'raw')
                Start-Fixture
                $back=$path
                $dir="$Drive\"
                $uuid=$volume.uuid
            }elseif($condition -eq 'direct'){
                $back="$dir\fixture.zdrive"
            }else{
                $null=New-Item -Type Directory $dir
                if($condition -eq 'compressed'){
                    compact.exe /C /I /Q $dir | Out-Null
                    if(!((Get-Item $dir).Attributes -band [IO.FileAttributes]::Compressed)){throw 'native compression unavailable'}
                }
                if($sample){
                    if(Test-Path "$Drive\"){throw "occupied"}
                    [IO.File]::WriteAllText("$dir\identity",$uuid)
                    $start=[Diagnostics.ProcessStartInfo]::new($pass)
                    $start.UseShellExecute=$false
                    $start.CreateNoWindow=$true
                    $start.RedirectStandardInput=$true
                    $start.RedirectStandardOutput=$true
                    foreach($v in @($dir,$Drive,$uuid)){$start.ArgumentList.Add($v)}
                    $child=[Diagnostics.Process]::Start($start)
                    if ($child.StandardOutput.ReadLineAsync().WaitAsync([timespan]::FromSeconds(10)).GetAwaiter().GetResult() -ne "$uuid $($child.Id)"){throw 'sample startup'}
                    $dir="$Drive\"
                }
            }
            $start=[Diagnostics.ProcessStartInfo]::new("$Bin\workload.exe")
            $start.UseShellExecute=$false
            $start.CreateNoWindow=$true
            $start.RedirectStandardOutput=$true
            foreach($v in @($condition,$dir,$back,"$Count",$uuid)){$start.ArgumentList.Add($v)}
            if($Sweep){
                if($volume.chunk -ne [int]$chunk.Replace('KiB','')*1024 -or $volume.level -ne [int]$level){throw 'wrong format'}
                $start.ArgumentList.Add('--tiny-sample')
            }
            $before=if($child){[ZDriveCounters]::WriteBytes($child)}else{0}
            $p=[Diagnostics.Process]::Start($start)
            $null=$p.Handle
            while(!$p.WaitForExit(10)){
                $mem=if($child){$child}else{$p}
                $mem.Refresh()
                $peakPrivate=[math]::Max($peakPrivate,$mem.PrivateMemorySize64)
                $peakWorking=[math]::Max($peakWorking,$mem.PeakWorkingSet64)
                if($peakPrivate -gt 512MB){throw 'application memory target exceeded'}
            }
            $result=$p.StandardOutput.ReadToEnd()
            if ($p.ExitCode){throw "workload failed $condition"}
            $row=$result | ConvertFrom-Json
            if ($Sweep){$row.condition=$variant}
            $writer=if($child){$child}else{$p}
            $writeBytes=[ZDriveCounters]::WriteBytes($writer)-$before
            $cpu=$p.TotalProcessorTime.TotalMilliseconds
            if ($child){$cpu+=$child.TotalProcessorTime.TotalMilliseconds}
            if ($mounted){$live=Assert-Volume}
        }finally{
            if ($child -and !$child.HasExited){
                if ($mounted){Stop-Fixture | Out-Null}
                if ($sample){$child.StandardInput.Close(); if (!$child.WaitForExit(10000) -or $child.ExitCode){throw 'sample teardown'}}
            }
        }
        if($mounted){$row.host_allocated_bytes=[ZDriveCounters]::Allocated($back)}
        $row | Add-Member -NotePropertyMembers ([ordered]@{commit=$commit;seed=$Seed;repetition=$rep;cpu_ms=$cpu;peak_private_bytes=$peakPrivate;peak_working_set=$peakWorking;host_write_bytes=$null;process_write_bytes=$writeBytes;process_write_ratio=if($row.initialized){$writeBytes/$row.initialized};live_allocated=$live.allocated;run_id=$uuid})
        $row | Export-Csv -Append -NoTypeInformation "$out\trials.csv"
        "$rep $variant $($row.elapsed_ms) ms"
    }
}
$rows=Import-Csv "$out\trials.csv"
if(($rows.dataset | Sort-Object -Unique).Count -ne 1 -or $rows.Count -ne 36){throw 'inconsistent trials'}
$rows | Where-Object repetition -ne 0 | Group-Object condition | ForEach-Object {
    $times=@($_.Group.elapsed_ms | ForEach-Object {[double]$_}|Sort-Object)
    [pscustomobject]@{condition=$_.Name;min_ms=$times[0];median_ms=$times[2];max_ms=$times[4]}
} | Export-Csv -NoTypeInformation "$out\summary.csv"
