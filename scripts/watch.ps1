param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug")
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class WatchProbe {
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
    static extern SafeFileHandle CreateFileW(string path,uint access,uint share,IntPtr sd,uint create,uint flags,IntPtr template);
    public static SafeFileHandle Open(string root){
        var h=CreateFileW(root,0x100081,7,IntPtr.Zero,3,0x42000000,IntPtr.Zero);
        if(h.IsInvalid)throw new System.ComponentModel.Win32Exception();
        return h;
    }
}
"@
try{
    Start-Fixture
    # Directory-watch access identical to Explorer, from an ordinary client.
    $watch=[WatchProbe]::Open("$Drive\")
    try{
        [IO.File]::WriteAllText("$Drive\marker",$run)
        $null=Assert-Volume
        & $cli unmount $Drive --uuid $volume.uuid 2> "$evidence\expected-busy.log"
        if(!$LASTEXITCODE -or (Get-Content "$evidence\expected-busy.log" -Raw) -notmatch 'busy:'){throw 'active watch must block unmount'}
        $null=Assert-Volume
        if([IO.File]::ReadAllText("$Drive\marker") -ne $run){throw 'watcher lost volume'}
    }finally{$watch.Dispose()}
    Stop-Fixture
    Start-Fixture
    if([IO.File]::ReadAllText("$Drive\marker") -ne $run){throw 'remount mismatch'}
    Stop-Fixture
    'Client watch verified'
}finally{if ($child -and !$child.HasExited){Stop-Fixture}}
