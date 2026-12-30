param([ValidateSet("off","shadow","auto")]$Gpu="off",[switch]$Adaptive,[switch]$Raw,[switch]$ProfileWrites,$Chunk='64KiB',[int]$Level=3,$Quota='2GiB',$Bin="$PSScriptRoot\..\target\debug",$Root="$env:LOCALAPPDATA\ZDriveTests",$Drive="Z:",[switch]$WindowsMetadata,[switch]$MountManager)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\host-path.ps1"
$script:child=$null
$Bin=(Resolve-Path $Bin).Path
$cli="$Bin\zdrive.exe"
$hostExe="$Bin\zd-windows.exe"
function Invoke-DriveCli {
    $result=& $cli @args
    if ($LASTEXITCODE) { throw "zdrive $($args[0]) failed" }
    $result
}
function Assert-Volume {
    Assert-HostPath $path 0
    $stats=Invoke-DriveCli stats $Drive --json | ConvertFrom-Json
    if ($script:child.HasExited -or $stats.pid -ne $script:child.Id -or $stats.uuid -ne $volume.uuid) {throw "wrong volume"}
    $stats
}
function Start-Fixture {
    $psi=[Diagnostics.ProcessStartInfo]::new($hostExe)
    $psi.UseShellExecute=$false
    $psi.CreateNoWindow=$true
    $psi.RedirectStandardOutput=$true
    $psi.RedirectStandardError=$true
    foreach($arg in @("mount",$path,$Drive)) {$psi.ArgumentList.Add($arg)}
    if($Gpu -ne 'off'){$psi.ArgumentList.Add("--gpu");$psi.ArgumentList.Add($Gpu)}
    if($Adaptive){$psi.ArgumentList.Add("--adaptive")}
    if($Raw){$psi.ArgumentList.Add("--raw")}
    if($MountManager){$psi.ArgumentList.Add("--mount-manager")}
    if ($ProfileWrites){
        $psi.Environment['ZDRIVE_TEST_RUN']=$run
        $psi.Environment['ZDRIVE_TEST_UUID']=$volume.uuid
    }
    $script:child=[Diagnostics.Process]::Start($psi)
    $line=$child.StandardOutput.ReadLineAsync().WaitAsync([timespan]::FromSeconds(15)).GetAwaiter().GetResult()
    if ($line -ne "mounted $Drive $($volume.uuid) pid=$($child.Id)") {
        if($child.HasExited){throw $child.StandardError.ReadToEnd()}
        throw "host startup failed: $line"
    }
    $null=Assert-Volume
}
function Stop-Fixture {
    $timeout=[Diagnostics.Stopwatch]::StartNew()
    while($true){
        $observed=Assert-Volume
        $reply=& $cli unmount $Drive --uuid $volume.uuid 2>&1
        if(!$LASTEXITCODE){break}
        "$reply" | Add-Content "$evidence\unmount.log"
        if("$reply" -notmatch '^Error: busy: [0-9]+ open handles$' -or $timeout.Elapsed.TotalSeconds -ge 5){
            $observed | ConvertTo-Json -Depth 5 | Set-Content "$evidence\busy.json"
            throw "fixture unmount failed $reply"
        }
        Start-Sleep -Milliseconds 50
    }
    if (!$child.WaitForExit(10000)) {throw "host timeout"}
    $log=$child.StandardError.ReadToEnd()
    Add-Content "$evidence\host.log" $log
    if($child.ExitCode -or (Test-Path "$Drive\")){throw "shutdown failed $log"}
    Invoke-DriveCli check $path --full | Tee-Object -FilePath "$evidence\checks.jsonl" -Append
}
if($Drive -notmatch '^[A-Za-z]:$' -or (Test-Path "$Drive\")){throw "occupied or invalid drive"}
$run=[guid]::NewGuid().ToString()
$path="$Root\runs\$run\fixture.zdrive"
$evidence="$Root\evidence\$run"
Assert-HostPath $path
Assert-HostPath $evidence
if ([IO.Directory]::Exists([IO.Path]::GetDirectoryName($path))) {throw "fixture exists"}
New-Item -ItemType Directory "$Root\runs" -Force | Out-Null
New-Item -ItemType Directory $evidence | Out-Null
"evidence $evidence"
$creationFlags = @(if ($WindowsMetadata) { '--windows-metadata' })
$volume=Invoke-DriveCli create $path --quota $Quota --chunk $Chunk --level $Level @creationFlags | ConvertFrom-Json
$volume | ConvertTo-Json | Set-Content "$evidence\volume.json"
