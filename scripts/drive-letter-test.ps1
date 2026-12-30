param(
    [Parameter(Mandatory)]$Bin,
    [Parameter(Mandatory)]$Root,
    [Parameter(Mandatory)][ValidatePattern('^[A-Z]:$')][string]$Drive
)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\fixture.ps1" -Bin $Bin -Root $Root -Drive $Drive
$letter=$Drive.Substring(0,1).ToLowerInvariant()
$help=& $hostExe
if($LASTEXITCODE -or "$help" -notmatch 'zd-windows.exe mount'){throw 'No host usage on startup'}
foreach($flag in '--help','-h','/?','help'){
    $output=& $hostExe $flag
    if($LASTEXITCODE -or "$output" -ne "$help"){throw "Unexpected help for $flag"}
}
$output=& $hostExe mount --help
if($LASTEXITCODE -or "$output" -ne "$help"){throw 'Missing mount help'}
$spellings=@($letter,$Drive,"$Drive\",($letter+':/'))
function Test-DriveMount($exe,$value,$arguments){
    $psi=[Diagnostics.ProcessStartInfo]::new($exe)
    $psi.UseShellExecute=$false
    $psi.CreateNoWindow=$true
    $psi.RedirectStandardOutput=$true
    $psi.RedirectStandardError=$true
    foreach($arg in $arguments){$psi.ArgumentList.Add($arg)}
    $proc=[Diagnostics.Process]::Start($psi)
    try {
        $line=$proc.StandardOutput.ReadLineAsync().WaitAsync([timespan]::FromSeconds(15)).GetAwaiter().GetResult()
        if(!$line -or !$line.StartsWith("mounted $Drive $($volume.uuid) pid=")){throw "Unexpected mount for $value. $line"}
        $hostId=[int]($line.Split('=')[-1])
        foreach($query in $spellings){
            $stats=Invoke-DriveCli stats $query --json | ConvertFrom-Json
            if($stats.uuid -ne $volume.uuid -or $stats.pid -ne $hostId){throw 'Wrong host or volume'}
        }
        $null=Invoke-DriveCli unmount $value --uuid $volume.uuid
        if(!$proc.WaitForExit(10000) -or $proc.ExitCode){throw 'Mount process failed to exit'}
        "Mount, stats and unmount passed for $([IO.Path]::GetFileName($exe)) $value"
    }finally{
        if(!$proc.HasExited){
            $current=& $cli stats $Drive --json 2>$null |ConvertFrom-Json
            if($current.uuid -eq $volume.uuid){
                $null=Invoke-DriveCli unmount $Drive --uuid $volume.uuid
            }
        }elseif($proc.ExitCode){$proc.StandardError.ReadToEnd()}
    }
}
foreach($value in $spellings){
    Test-DriveMount $cli $value @('mount',$path,'--drive',$value)
}
Test-DriveMount $hostExe $Drive @('mount',$path,$Drive)
Test-DriveMount $hostExe "$Drive\" @('mount',$path,'--drive',"$Drive\")
Test-DriveMount $hostExe $letter @('mount','--drive',$letter,$path)
Test-DriveMount $hostExe $Drive @('mount',$path,"--drive=$Drive")
$null=Invoke-DriveCli check $path --full
