param([Parameter(Mandatory)]$Exe,$Drive='Z:',[string[]]$Cases,$Bin="$PSScriptRoot\..\target\debug")
if ((Get-FileHash $Exe).Hash -ne '08C8B8F6C56F9147FE9BE7ED8FE437952DC3E6C5F26A519CFD9395DEFF4ADC30'){throw 'expected upstream 2.2.26323 x64'}
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
$old=$env:Path
try {
    $env:Path="C:\Program Files (x86)\WinFsp\bin;$old"
    $all=& $Exe --external --list
    if (!$all) {throw 'missing test list'}
    Start-Fixture
    foreach($case in $all){
        $reason=switch -Regex ($case) {
            '^(stream|reparse|setsecurity|setvolinfo|getfileattr|getsecurity|delete_access)|^create_(sd|notraverse|backup|restore)' {'unsupported or privileged';break}
            '^exec' {'direct execution failed with error 1005';break}
            '_ex_test' {'POSIX unlink and rename disabled';break}
            'volume_test|expire_cache' {'not exercised in external mode';break}
            default {''}
        }
        if ($Cases){if($Cases -notcontains $case){$reason='filtered'}elseif($case -eq 'exec_test'){$reason=''}}
        if ($reason) {"$case SKIP $reason" | Add-Content "$evidence\upstream.txt";continue}
        $null=Assert-Volume
        $p=[Diagnostics.ProcessStartInfo]::new($Exe,"--external --resilient $case")
        $p.WorkingDirectory="$Drive\"
        $p.UseShellExecute=$false
        $p.CreateNoWindow=$true
        $p.RedirectStandardOutput=$true
        $p.RedirectStandardError=$true
        $proc=[Diagnostics.Process]::Start($p)
        if (!$proc.WaitForExit(30000)){throw "timeout $case"}
        $text=$proc.StandardOutput.ReadToEnd()+$proc.StandardError.ReadToEnd()
        $text | Add-Content "$evidence\upstream.txt"
        "$case $($proc.ExitCode)"
        if ($proc.ExitCode -or $text -notmatch 'OK') {throw "$case failed $text"}
    }
}finally{ $env:Path=$old; if($child -and !$child.HasExited){Stop-Fixture} }
