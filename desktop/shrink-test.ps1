param([Parameter(Mandatory)]$Bin,[Parameter(Mandatory)]$Root,[Parameter(Mandatory)][ValidatePattern('^[A-Z]:$')][string]$Drive)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\..\scripts\host-path.ps1"
$work=Join-Path (Resolve-Path -LiteralPath $Root).Path ("zd-shrink-"+[guid]::NewGuid())
Assert-HostPath $work 640MB
$null=New-Item -ItemType Directory $work
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$psi=[Diagnostics.ProcessStartInfo]::new("$Bin\ZstdDrive.exe")
$psi.UseShellExecute=$false
$psi.WorkingDirectory=$work
$psi.Environment['LOCALAPPDATA']=$psi.Environment['USERPROFILE']=$work
$psi.ArgumentList.Add('--isolated-test')
if($Drive){
    if(Test-Path "$Drive\"){throw 'Letter already in use'}
    $fixture="$work\private\Projects.zdrive"
    $volume=& "$Bin\zdrive.exe" create $fixture --quota 100GiB|ConvertFrom-Json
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
    }while($timer.Elapsed.TotalSeconds -lt 95)
    $all.Current.Name|Set-Content "$work\controls.txt"
    throw "Missing $Name in $work"
}
function Invoke-Control($Name){
    $element=Find-Control $Name
    $action=$element.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
    $action.Invoke()
    Start-Sleep -Milliseconds 180
}
# AccessKit simulates a click at the center of each control. Scroll the
# disposable app first so the target is visible even on smaller desktops.
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class ShrinkWindow {
 [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h,int msg,IntPtr wParam,IntPtr lParam);
 [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h,out RECT r);
 [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr h);
 public struct RECT {public int X,Y,W,H;}
}
"@
function Scroll-Volume([bool]$down){
    $handle=$proc.MainWindowHandle
    $dpi=[ShrinkWindow]::SetThreadDpiAwarenessContext(-4)
    try{
        $bounds=[ShrinkWindow+RECT]::new()
        if(![ShrinkWindow]::GetClientRect($handle,[ref]$bounds)){throw 'No client area'}
        $from=110
        $to=$bounds.H-30
        if(!$down){$from,$to=$to,$from}
        foreach($msg in 512,513,512,514){
            $pos=($bounds.W-8) -bor ($from -shl 16)
            $null=[ShrinkWindow]::PostMessage($handle,$msg,[int]($msg -eq 513 -or $from -eq $to -and $msg -eq 512),$pos)
            if($msg -eq 513){$from=$to}
            Start-Sleep -Milliseconds 115
        }
    }finally{$null=[ShrinkWindow]::SetThreadDpiAwarenessContext($dpi)}
}
try{
    if($Drive){
        $null=Find-Control "Mounted on $Drive"
        $null=Find-Control '*Last hour*'
        $stats=& "$Bin\zdrive.exe" stats $Drive --json |ConvertFrom-Json
        if($LASTEXITCODE -or $stats.uuid -ne $volume.uuid -or !$stats.mapping_matches){throw 'Unexpected mount'}
        & "$Bin\zdrive.exe" shrink $fixture --uuid $volume.uuid 2> "$work\expected-busy.log"
        if(!$LASTEXITCODE -or (Get-Content -Raw "$work\expected-busy.log") -notmatch 'busy'){throw 'expected mounted refusal'}
        $bytes=[byte[]]::new(192MB)
        [Random]::new(198).NextBytes($bytes)
        [IO.File]::WriteAllBytes("$Drive\discard",$bytes)
        [IO.File]::WriteAllBytes("$Drive\keep",$bytes)
        [IO.File]::Delete("$Drive\discard")
        Invoke-Control 'Unmount…'
        Invoke-Control "Unmount $Drive"
        $null=Find-Control 'Mount'
        $before=(Get-Item $fixture).Length
        Invoke-Control 'Shrink…'
        Invoke-Control 'Shrink volume'
        $null=Find-Control 'Shrink complete*'
        $after=(Get-Item $fixture).Length
        "Length before $before; after $after"
        if($after -ge $before){throw 'did not pack'}
        & "$Bin\zdrive.exe" check $fixture --full
        if($LASTEXITCODE){throw 'check'}
        Invoke-Control 'Mount'
        $null=Find-Control "Mounted on $Drive"
        $stats=& "$Bin\zdrive.exe" stats $Drive --json|ConvertFrom-Json
        if(!$stats.mapping_matches -or $stats.uuid -ne $volume.uuid -or $stats.quota -ne 100GB){throw 'identity mismatch'}
        if(![Linq.Enumerable]::SequenceEqual[byte]($bytes,[IO.File]::ReadAllBytes("$Drive\keep"))){throw 'data mismatch'}
        "Matched 192 MiB on remount, same UUID and quota in $work"
        [IO.File]::Delete("$Drive\keep")
        Scroll-Volume $true
        $toggle=Find-Control 'After every clean unmount'
        $toggle.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle()
        Start-Sleep -Milliseconds 700
        if((Get-Content "$work\.zdrive\config.toml" -Raw) -notmatch 'after_unmount = true'){throw 'toggle failed'}
        Scroll-Volume $false
        Invoke-Control 'Unmount…'
        Invoke-Control "Unmount $Drive"
        $null=Find-Control 'Shrink complete*'
        Start-Sleep -Milliseconds 700
        if((Get-Content "$work\.zdrive\config.toml" -Raw) -notmatch 'last_shrink = [0-9]+'){throw 'automatic shrink timestamp missing'}
        'Automatic post-unmount shrink verified'
    }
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
