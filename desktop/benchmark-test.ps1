param([Parameter(Mandatory)]$Bin,[Parameter(Mandatory)]$Root,[ValidatePattern('^[A-Z]:$')][string]$Drive)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\..\scripts\host-path.ps1"
$work=Join-Path (Resolve-Path $Root).Path ("ui-"+[guid]::NewGuid())
Assert-HostPath $work 128MB
$null=New-Item -ItemType Directory $work
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$psi=[Diagnostics.ProcessStartInfo]::new("$Bin\ZstdDrive.exe")
$psi.UseShellExecute=$false
$psi.WorkingDirectory=$work
$psi.Environment['LOCALAPPDATA']=$psi.Environment['USERPROFILE']=$work
$psi.ArgumentList.Add('--isolated-test')
if($Drive){
    if(Test-Path "$Drive\"){throw 'Letter already in use'}
    $fixture="$work\private\ui.zdrive"
    $volume=& "$Bin\zdrive.exe" create $fixture|ConvertFrom-Json
    if($LASTEXITCODE){throw 'fixture creation'}
    $null=New-Item -ItemType Directory "$work\.zdrive"
    @"
start_with_windows = false
gpu_enabled = true
[[auto_mount]]
path = '$fixture'
drive = '$Drive'
uuid = '$($volume.uuid)'
"@|Set-Content "$work\.zdrive\config.toml"
}
$proc=[Diagnostics.Process]::Start($psi)
function Find-Control($Name){
    $timer=[Diagnostics.Stopwatch]::StartNew()
    do{
        Start-Sleep -Milliseconds 150
        $proc.Refresh()
        if($proc.HasExited){throw "Test app exited unexpectedly"}
        if($proc.MainWindowHandle -eq [IntPtr]::Zero){continue}
        $window=[System.Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
        if($window.Current.ProcessId -ne $proc.Id){throw "Wrong process"}
        $all=$window.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition)
        foreach($item in $all){if($item.Current.Name -like $Name){return $item}}
    }while($timer.Elapsed.TotalSeconds -lt 12)
    $all.Current.Name|Set-Content "$work\controls.txt"
    throw "Missing $Name in $work"
}
function Invoke-Control($Name){
    $element=Find-Control $Name
    $action=$element.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
    $action.Invoke()
    Start-Sleep -Milliseconds 180
}
try{
    if($Drive){
        $null=Find-Control "Mounted on $Drive"
        $null=Find-Control '*Last hour*'
        $null=Find-Control '*DirectStorage comparison*'
        $stats=& "$Bin\zdrive.exe" stats $Drive --json |ConvertFrom-Json
        if($LASTEXITCODE -or $stats.uuid -ne $volume.uuid -or !$stats.mapping_matches){throw 'Unexpected mount'}
        $data=[byte[]]::new(8MB)
        [Array]::Fill[byte]($data,37)
        [IO.File]::WriteAllBytes("$Drive\activity.bin",$data)
        if(![Linq.Enumerable]::SequenceEqual[byte]($data,[IO.File]::ReadAllBytes("$Drive\activity.bin"))){throw 'read mismatch'}
        $null=Find-Control 'Write*MiB/s*'
        Invoke-Control 'Maximize or restore'
        Start-Sleep -Milliseconds 450
        $off=Find-Control 'Off'
        $off.SetFocus()
        Start-Sleep -Milliseconds 250
        Invoke-Control 'Off'
        $null=Find-Control 'CPU only'
        Invoke-Control 'Unmount…'
        Invoke-Control "Unmount $Drive"
        $null=Find-Control 'Mount'
        & "$Bin\zdrive.exe" check $fixture --full
        if($LASTEXITCODE){throw 'full check'}
    }
    Invoke-Control 'Benchmark'
    $null=Find-Control 'C:  ·  Disk *'
    Invoke-Control 'Run benchmark'
    $null=Find-Control '*allocated*Five warm runs*'
    Invoke-Control 'Settings'
    $null=Find-Control 'GPU decompression'
    "Benchmark and GPU settings available in $work"
}finally{
    Start-Sleep -Milliseconds 500
    if($Drive -and (Test-Path "$Drive\")){
        $stats=& "$Bin\zdrive.exe" stats $Drive --json |ConvertFrom-Json
        if(!$LASTEXITCODE -and $stats.uuid -eq $volume.uuid -and $stats.mapping_matches){
            & "$Bin\zdrive.exe" unmount $Drive --uuid $volume.uuid
            Start-Sleep -Seconds 3
        }
    }
    Start-Sleep -Milliseconds 400
    $proc.Refresh()
    if(!$proc.HasExited){$null=$proc.CloseMainWindow(); if(!$proc.WaitForExit(8000)){throw "Isolated UI still active PID $($proc.Id)"}}
}
