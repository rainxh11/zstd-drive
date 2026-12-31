param([Parameter(Mandatory)]$Bin,[Parameter(Mandatory)]$Root)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\..\scripts\host-path.ps1"
$work=Join-Path $Root ("window-"+[guid]::NewGuid())
Assert-HostPath $work 128MB
$null=New-Item -ItemType Directory $work
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$psi=[Diagnostics.ProcessStartInfo]::new("$Bin\ZstdDrive.exe")
$psi.UseShellExecute=$false
$psi.WorkingDirectory=$work
$psi.Environment['LOCALAPPDATA']=$psi.Environment['USERPROFILE']=$work
$psi.ArgumentList.Add('--isolated-test')
. "$PSScriptRoot\exit-test-app.ps1"
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class Capture {
 [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h,int msg,IntPtr wParam,IntPtr lParam);
 [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr h);
 [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
 [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr h,int how);
 [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h,int msg,IntPtr wParam,IntPtr lParam);
 [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h,ref XY p);
 public struct XY {public int X,Y;}
 [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr h);
}
"@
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
function Send-Mouse($message,$flags,[int]$x,[int]$y) {
    $proc.Refresh()
    if($proc.HasExited){throw 'exited'}
    $null=[Capture]::PostMessage($proc.MainWindowHandle,$message,$flags,($x -bor ($y -shl 16)))
    Start-Sleep -Milliseconds 85
}

function Hit-Button($name,[bool]$click){
    $element=Find-Control $name
    $button=$element.Current.BoundingRectangle
    $h=$proc.MainWindowHandle
    $point=[Capture+XY]::new()
    $null=[Capture]::ClientToScreen($h,[ref]$point)
    $x=[int]($button.Left+$button.Width/2)
    $y=[int]($button.Top+$button.Height/2)
    $screen=($x -band 65535) -bor ($y -shl 16)
    Send-Mouse 512 0 ($x-$point.X) ($y-$point.Y)
    $area=[Capture]::SendMessage($h,132,0,$screen)
    "$name client $($x-$point.X),$($y-$point.Y) hit=$area"
    if(!$click){return}
    if($area -ne 1){throw 'button is not in the client area'}
    Send-Mouse 513 1 ($x-$point.X) ($y-$point.Y)
    Send-Mouse 514 0 ($x-$point.X) ($y-$point.Y)
    Start-Sleep -Milliseconds 550
}
try{
    $null=[Capture]::SetThreadDpiAwarenessContext(-4)
    $null=Find-Control 'Minimize'
    Start-Sleep -Milliseconds 550
    $h=$proc.MainWindowHandle
    Hit-Button 'Settings' $true
    Hit-Button 'Refresh status' $true
    if(!(Test-Path 'HKLM:\SYSTEM\CurrentControlSet\Services\ZstdDrive') -and
        (Test-Path "$Bin\driver\zstddrive.sys")){
        $null=Find-Control 'Install driver'
        'Missing ZstdDrive service offers installation'
    }
    Hit-Button 'Minimize' $false
    Hit-Button 'Maximize or restore' $false
    Hit-Button 'Close' $false
    Hit-Button 'Maximize or restore' $true
    if(![Capture]::IsZoomed($h)){throw 'did not maximize'}
    Hit-Button 'Maximize or restore' $true
    if([Capture]::IsZoomed($h)){throw 'did not restore'}
    Hit-Button 'Minimize' $true
    if(![Capture]::IsIconic($h)){throw 'did not minimize'}
    $null=[Capture]::ShowWindowAsync($h,9)
    Start-Sleep -Milliseconds 550
    Hit-Button 'Close' $true
    if($proc.HasExited -or [TestTray]::IsWindowVisible($h)){throw 'Close should hide to tray'}
    $null=[TestTray]::PostMessage($h,32835,0,1024)
    Start-Sleep -Milliseconds 500
    if(![TestTray]::IsWindowVisible($h)){throw 'Tray activation should restore the window'}
    if(!$proc.CloseMainWindow()){throw 'Window close request failed'}
    Start-Sleep -Milliseconds 500
    if($proc.HasExited -or [TestTray]::IsWindowVisible($h)){throw 'WM_CLOSE should also hide to tray'}
    "Minimize, maximize, restore and close to tray passed"
}finally{
    Exit-TestDesktop $proc $h
}
if($proc.ExitCode){throw 'Abnormal exit'}
"Tray exit passed"
