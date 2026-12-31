# Windows desktop smoke test. No driver, worker, shell installation or global input.
[CmdletBinding()]
param([string]$Exe="$PSScriptRoot\target\debug\ZstdDrive.exe")
$ErrorActionPreference='Stop'
$homeDir=(New-Item -ItemType Directory "$PSScriptRoot\target\tray-$([guid]::NewGuid())").FullName
$exePath=(Resolve-Path -LiteralPath $Exe).Path
if(-not ('ZdTrayCheck' -as [type])){
Add-Type @"
using System;

using System.Runtime.InteropServices;
public static class ZdTrayCheck {
 [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
 [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hwnd,uint message,IntPtr w,IntPtr l);
 [DllImport("user32.dll")] public static extern uint RegisterWindowMessageW([MarshalAs(UnmanagedType.LPWStr)] string name);
 [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd,out uint pid);
 [DllImport("user32.dll")] static extern IntPtr FindWindowExW(IntPtr parent,IntPtr after,[MarshalAs(UnmanagedType.LPWStr)]string name,[MarshalAs(UnmanagedType.LPWStr)]string title);
 [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr hwnd,uint message,IntPtr w,IntPtr l);
 [DllImport("user32.dll")] public static extern int GetWindowLongW(IntPtr hwnd,int index);
 [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr hwnd);
 [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hwnd);
 [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hwnd);
 [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
 [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hwnd,out RECT r);
 [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr hwnd,ref POINT p);
 public struct POINT {public int x,y;}
 public struct RECT {public int left,top,right,bottom;}
 public static int Hit(IntPtr h,int x,int y){
     var p=new POINT{x=x,y=y};ClientToScreen(h,ref p);
     return (int)SendMessageW(h,0x84,IntPtr.Zero,(IntPtr)((p.x&65535)|(p.y<<16)));
 }
 public static IntPtr Menu(uint process) {
    IntPtr window=IntPtr.Zero;
    while((window=FindWindowExW(IntPtr.Zero,window,null,"ZstdDrive menu"))!=IntPtr.Zero){
        uint pid;
        GetWindowThreadProcessId(window,out pid);
        if(pid==process && IsWindowVisible(window))return window;
    }
    return IntPtr.Zero;
 }
}
"@
}
function Start-TrayCheck([string[]]$Arguments){
    $opts=[Diagnostics.ProcessStartInfo]::new($exePath)
    $opts.UseShellExecute=$false
    $opts.WorkingDirectory=$homeDir
    $opts.Environment['LOCALAPPDATA']=$homeDir
    foreach($arg in $Arguments){$opts.ArgumentList.Add($arg)}
    [Diagnostics.Process]::Start($opts)
}
function Wait-TrayCheck($condition,[string]$step){
    $limit=(Get-Date).AddSeconds(8)
    do{
        Start-Sleep -Milliseconds 100
        $app.Refresh()
        if($app.HasExited){throw "Unexpected exit at $step"}
        if(& $condition){return}
    }until((Get-Date) -gt $limit)
    throw "Timed out at $step"
}
function Send-TrayMessage([uint32]$msg,[int]$w=0,[int]$l=0){
    if(![ZdTrayCheck]::PostMessageW($handle,$msg,$w,$l)){throw "PostMessage failed at $msg"}
}
function Hide-Dashboard{
    Send-TrayMessage 0x10
    Wait-TrayCheck {![ZdTrayCheck]::IsWindowVisible($handle)} 'close to tray'
}
function Show-TrayMenu{
    Send-TrayMessage 0x8351 -1 ((0x5a44 -shl 16) -bor 0x7b)
    Wait-TrayCheck { [ZdTrayCheck]::Menu($app.Id) -ne [IntPtr]::Zero } 'custom tray window'
    $script:menu=[ZdTrayCheck]::Menu($app.Id)

    Start-Sleep -Milliseconds 150
    if(!([ZdTrayCheck]::GetWindowLongW($menu,-20) -band 0x80)){throw 'Expected WS_EX_TOOLWINDOW'}
    if([ZdTrayCheck]::GetWindowLongW($menu,-16) -band 0x40000){throw 'Popup must not resize'}
}
function Send-MenuKey([int]$key){
    foreach($m in 0x100,0x101){
        if(![ZdTrayCheck]::PostMessageW($menu,$m,$key,0)){throw 'Menu key rejected'}
    }
}
function Wait-MenuClosed{
    Wait-TrayCheck { [ZdTrayCheck]::Menu($app.Id) -eq [IntPtr]::Zero } 'dismiss menu'
    Start-Sleep -Milliseconds 140
}
$null=[ZdTrayCheck]::SetThreadDpiAwarenessContext(-4)
$app=Start-TrayCheck
try{
    Wait-TrayCheck {$app.MainWindowHandle -ne [IntPtr]::Zero -and $app.MainWindowTitle -eq 'ZstdDrive'} 'root dashboard'
    $handle=$app.MainWindowHandle
    $r=New-Object ZdTrayCheck+RECT
    $null=[ZdTrayCheck]::GetClientRect($handle,[ref]$r)
    if([ZdTrayCheck]::Hit($handle,200,30) -ne 2 -or [ZdTrayCheck]::Hit($handle,1,150) -ne 10 -or
       [ZdTrayCheck]::Hit($handle,($r.right-2),($r.bottom-2)) -ne 17 -or
       [ZdTrayCheck]::Hit($handle,($r.right-25),25) -ne 1){throw 'Unexpected caption, edge or button hit region'}
    "Custom caption and resize hit tests passed"
    Send-TrayMessage 0xa3 2 0
    Wait-TrayCheck {[ZdTrayCheck]::IsZoomed($handle)} 'double-click maximize'
    Send-TrayMessage 0xa3 2 0
    Wait-TrayCheck {![ZdTrayCheck]::IsZoomed($handle)} 'double-click restore'
    Send-TrayMessage 0x112 0xf020
    Wait-TrayCheck {[ZdTrayCheck]::IsIconic($handle)} 'minimize'
    Send-TrayMessage 0x8351 0 ((0x5a44 -shl 16) -bor 0x400)
    Wait-TrayCheck {![ZdTrayCheck]::IsIconic($handle)} 'restore minimized window'
    Hide-Dashboard
    Send-TrayMessage 0x8351 0 ((0x5a44 -shl 16) -bor 0x400)
    Wait-TrayCheck {[ZdTrayCheck]::IsWindowVisible($handle)} 'icon activation'
    Hide-Dashboard
    $other=Start-TrayCheck
    if(!$other.WaitForExit(6000) -or $other.ExitCode){throw 'Second dashboard instance'}
    Wait-TrayCheck {[ZdTrayCheck]::IsWindowVisible($handle)} 'relaunch activation'
    Hide-Dashboard
    $folder=(New-Item -Type Directory "$homeDir\Test directory").FullName
    $other=Start-TrayCheck @('--flag',$folder)
    if(!$other.WaitForExit(6000) -or $other.ExitCode){throw 'Explorer activation'}
    Wait-TrayCheck {[ZdTrayCheck]::IsWindowVisible($handle)} 'Explorer restore'
    $cfg=Get-Content -Raw "$homeDir\ZstdDrive\NTFS\settings.json" | ConvertFrom-Json
    if($cfg.folders[0] -ne $folder){throw 'Explorer folder missing'}
    Send-TrayMessage ([ZdTrayCheck]::RegisterWindowMessageW('TaskbarCreated'))
    Hide-Dashboard
    Show-TrayMenu
    "Custom popup opened"
    Send-MenuKey 0x53
    Start-Sleep -Milliseconds 100
    if((Test-Path "$homeDir\ZstdDrive\NTFS\action.json") -or ![ZdTrayCheck]::IsWindowVisible($menu)){throw 'Offline scan must be disabled'}
    Send-MenuKey 0x1b
    Wait-MenuClosed
    Show-TrayMenu
    Send-TrayMessage 0x8351 -1 ((0x5a44 -shl 16) -bor 0x7b)
    Wait-MenuClosed
    Show-TrayMenu
    Send-MenuKey 0x54
    Wait-MenuClosed
    Wait-TrayCheck {[ZdTrayCheck]::IsWindowVisible($handle)} 'open settings'
    Hide-Dashboard
    # Replay just one heartbeat in the private profile while the window is hidden.
    $status=@{heartbeat=[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds();active=1;packed=0;recalled=0;input=0;stored=0;output=0;pack_secs=0;read_secs=0;errors=0;last_error="";task="";benchmark=@();hints=0}
    $status | ConvertTo-Json | Set-Content "$homeDir\ZstdDrive\NTFS\status.json" -Encoding utf8
    Start-Sleep -Milliseconds 1400
    Show-TrayMenu
    Send-MenuKey 0x53
    Wait-MenuClosed
    Wait-TrayCheck {Test-Path -LiteralPath "$homeDir\ZstdDrive\NTFS\action.json"} 'scan request'
    $action=Get-Content "$homeDir\ZstdDrive\NTFS\action.json" -Raw | ConvertFrom-Json
    if($action -ne 'Scan'){throw "Unexpected worker action $action"}
    Hide-Dashboard
    Show-TrayMenu
    Send-MenuKey 0x58
    if(!$app.WaitForExit(5000) -or $app.ExitCode){throw "Exit ZstdDrive did not close the dashboard"}
    'Tray smoke checks passed'
}finally{
    # Only the disposable processes started by this test.
    foreach($child in $other,$app){
        if($child -and !$child.HasExited){$child.Kill();$null=$child.WaitForExit(3000)}
    }
}
