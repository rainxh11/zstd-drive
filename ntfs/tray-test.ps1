# Windows desktop smoke test. No driver, worker, shell installation or global input.
[CmdletBinding()]
param([string]$Exe="$PSScriptRoot\target\debug\ZstdDrive.exe")
$ErrorActionPreference='Stop'
$homeDir=(New-Item -ItemType Directory "$PSScriptRoot\target\tray-$([guid]::NewGuid())").FullName
$exePath=(Resolve-Path -LiteralPath $Exe).Path
if(-not ('ZdTrayCheck' -as [type])){
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class ZdTrayCheck {
 [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
 [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hwnd,uint message,IntPtr w,IntPtr l);
 [DllImport("user32.dll")] public static extern uint RegisterWindowMessageW([MarshalAs(UnmanagedType.LPWStr)] string name);
 [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd,out uint pid);
 [DllImport("user32.dll")] static extern IntPtr FindWindowExW(IntPtr parent,IntPtr after,[MarshalAs(UnmanagedType.LPWStr)]string name,string title);
 [DllImport("user32.dll")] static extern IntPtr SendMessageW(IntPtr hwnd,uint message,IntPtr w,IntPtr l);
 [DllImport("user32.dll")] static extern int GetMenuItemCount(IntPtr menu);
 [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern int GetMenuStringW(IntPtr menu,uint item,StringBuilder text,int length,uint flags);
 public static string Menu(uint process) {
    IntPtr window=IntPtr.Zero;
    while((window=FindWindowExW(IntPtr.Zero,window,"#32768",null))!=IntPtr.Zero){
        uint pid;
        GetWindowThreadProcessId(window,out pid);
        if(pid!=process)continue;
        IntPtr menu=SendMessageW(window,0x01e1,IntPtr.Zero,IntPtr.Zero);
        var result=new StringBuilder();
        for(uint n=0;n<GetMenuItemCount(menu);n++){
            var text=new StringBuilder(256);
            GetMenuStringW(menu,n,text,256,0x400);
            result.AppendLine(text.ToString().Replace("&",""));
        }
        return result.ToString();
    }
    return "";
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
    Wait-TrayCheck { [ZdTrayCheck]::Menu($app.Id).Contains('Exit ZstdDrive') } 'open context menu'
    [ZdTrayCheck]::Menu($app.Id)
}
$app=Start-TrayCheck
try{
    Wait-TrayCheck {$app.MainWindowHandle -ne [IntPtr]::Zero} 'first window'
    # winit can briefly expose its bootstrap HWND before the actual dashboard.
    Wait-TrayCheck {$app.MainWindowTitle -eq 'ZstdDrive'} 'root dashboard'
    $handle=$app.MainWindowHandle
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
    $menu=Show-TrayMenu
    $menu
    foreach($text in 'Worker offline','Open ZstdDrive','Folders','Add folder','Scan now','Benchmark','Settings','Exit ZstdDrive'){
        if(!$menu.Contains($text)){throw "Missing menu item $text"}
    }
    Send-TrayMessage 0x100 0x54
    Wait-TrayCheck {[ZdTrayCheck]::IsWindowVisible($handle)} 'open settings'
    Hide-Dashboard
    # Replay just one heartbeat in the private profile while the window is hidden.
    $status=@{heartbeat=[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds();active=1;packed=0;recalled=0;input=0;stored=0;output=0;pack_secs=0;read_secs=0;errors=0;last_error="";task="";benchmark=@();hints=0}
    $status | ConvertTo-Json | Set-Content "$homeDir\ZstdDrive\NTFS\status.json" -Encoding utf8
    Start-Sleep -Milliseconds 1400
    $updated=Show-TrayMenu
    $updated
    if(!$updated.Contains("1 active folder") -or !$updated.Contains("keep worker running")){throw "Hidden dashboard stale status"}
    Send-TrayMessage 0x100 0x53
    Wait-TrayCheck {Test-Path -LiteralPath "$homeDir\ZstdDrive\NTFS\action.json"} 'scan request'
    $action=Get-Content "$homeDir\ZstdDrive\NTFS\action.json" -Raw | ConvertFrom-Json
    if($action -ne 'Scan'){throw "Unexpected worker action $action"}
    Hide-Dashboard
    $null=Show-TrayMenu
    Send-TrayMessage 0x100 0x58
    if(!$app.WaitForExit(5000) -or $app.ExitCode){throw "Exit ZstdDrive did not close the dashboard"}
    'Tray smoke checks passed'
}finally{
    # Only the disposable processes started by this test.
    foreach($child in $other,$app){
        if($child -and !$child.HasExited){$child.Kill();$null=$child.WaitForExit(3000)}
    }
}
