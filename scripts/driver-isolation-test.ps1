# Regression check on a machine with stock WinFsp running and no ZstdDrive service.
param([Parameter(Mandatory)][string]$Bin)
$ErrorActionPreference='Stop'
if(Test-Path 'HKLM:\SYSTEM\CurrentControlSet\Services\ZstdDrive'){throw 'Requires an absent ZstdDrive service'}
function Get-RunningWinFsp {
    Get-CimInstance Win32_SystemDriver -Filter "Name LIKE 'WinFsp%' AND State='Running'" |
        Where-Object Name -Match '^WinFsp(\+.*)?$' | Sort-Object Name | ForEach-Object Name
}
$before=@(Get-RunningWinFsp)
if(!$before.Count){throw 'Requires running WinFsp'}
& "$Bin\zd-driver.exe" verify
if($LASTEXITCODE){throw 'Package verification failed'}
$dll=(Resolve-Path "$Bin\driver\winfsp-x64.dll").Path
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class PrivateRuntime {
    [DllImport(@"$dll", ExactSpelling=true)]
    public static extern uint FspFsctlStartService();
    [DllImport(@"$dll", ExactSpelling=true, CharSet=CharSet.Unicode)]
    public static extern uint FspFsctlGetVolumeList(string device, IntPtr buffer, ref UIntPtr size);
}
"@
$missing=0xc000000eu
foreach($name in 'WinFsp.Disk','WinFsp.Net','ZstdDrive.Disk','ZstdDrive.Net'){
    $size=[UIntPtr]::Zero
    if([PrivateRuntime]::FspFsctlGetVolumeList($name,[IntPtr]::Zero,[ref]$size) -ne $missing){
        throw "Unexpected device resolution for $name"
    }
}
if([PrivateRuntime]::FspFsctlStartService() -ne $missing){throw 'Unexpected service fallback'}
if(Compare-Object $before @(Get-RunningWinFsp)){throw 'WinFsp service state changed'}
"Private runtime isolation passed with $before running"
