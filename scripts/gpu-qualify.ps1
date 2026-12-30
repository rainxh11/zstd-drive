param([Parameter(Mandatory)]$Bin,[Parameter(Mandatory)]$Root,[ValidatePattern('^[A-Z]:$')]$Drive='C:')
$ErrorActionPreference='Stop'
. "$PSScriptRoot\host-path.ps1"
$work=Join-Path (Resolve-Path $Root).Path ("qualification-"+[guid]::NewGuid())
Assert-HostPath $work 8MB
$null=New-Item -ItemType Directory $work
"Evidence $work"
$psi=[Diagnostics.ProcessStartInfo]::new("$Bin\zdrive.exe","benchmark --drive $Drive --qualify")
$psi.UseShellExecute=$false
$psi.CreateNoWindow=$true
$psi.RedirectStandardOutput=$psi.RedirectStandardError=$true
$p=[Diagnostics.Process]::Start($psi)
$out=$p.StandardOutput.ReadToEndAsync()
$err=$p.StandardError.ReadToEndAsync()
$samples=while(!$p.HasExited){
    $counter=Get-Counter '\GPU Engine(*)\Utilization Percentage' -ErrorAction SilentlyContinue
    if($counter){
        $counter.CounterSamples |Where-Object CookedValue -gt 0 | Select-Object InstanceName,CookedValue,Timestamp
    }else{Start-Sleep -Milliseconds 500}
}
$p.WaitForExit()
$out.Result.TrimEnd()|Set-Content "$work\result.json"
if($p.ExitCode){throw $err.Result}
$data=$out.Result|ConvertFrom-Json
$trace=foreach($row in $data.rows){
    if($row.device){
        $samples | Where-Object InstanceName -like "pid_$($row.device.pid)_*" | Select-Object @{Name='Backend';Expression={$row.name}},InstanceName,CookedValue,Timestamp
    }
}
$trace|Export-Csv -NoTypeInformation "$work\engines.csv"
$trace|Group-Object Backend,InstanceName|Select-Object Name,Count
$data.rows|Select-Object name,mib_s,p99_us,error|Format-Table
if($data.frames -lt 10000 -or $data.profiles.Count -ne 18 -or ($data.profiles|Where-Object error) -or ($data.rows|Where-Object error)){
    throw 'Qualification incomplete, inspect result.json'
}
