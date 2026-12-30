param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug")
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
Add-Type -TypeDefinition @"
using System;
using System.IO;
using System.Threading.Tasks;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class AppendProbe {
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode,SetLastError=true)]
    static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr attrs, uint create, uint flags, IntPtr tmpl);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool WriteFile(SafeFileHandle h, byte[] b, int size, out uint written, IntPtr ov);
    public static void Test(string name){
        File.Create(name).Dispose();
        Parallel.For(0,2,i=>{
            using(var h=CreateFileW(name,4,3,IntPtr.Zero,3,0x80000000,IntPtr.Zero)){
                if(h.IsInvalid)throw new IOException("open for append failed");
                for(int j=0;j<32;j++){
                    uint n;
                    if(!WriteFile(h,new byte[]{(byte)i,(byte)j},2,out n,IntPtr.Zero)||n!=2)
                        throw new IOException("append failed");
                }
            }
        });
    }
}
"@
function Test-Names {
    $null=Assert-Volume
    $items=[IO.Directory]::GetFiles("$Drive\items")
    if($items.Count -ne 2048){throw 'enumeration count'}
    $seen=[Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach($item in $items){if(!$seen.Add([IO.Path]::GetFileName($item))){throw 'duplicate name'}}
    foreach($n in 1..2048){if(!$seen.Contains("É$n-ق")){throw "missing item $n"}}
    $bytes=[IO.File]::ReadAllBytes("$Drive\events")
    if($bytes.Length -ne 128){throw 'append size'}
    $next=@(0,0)
    for($i=0;$i -lt 128;$i+=2){
        $stream=$bytes[$i]
        if($stream -gt 1 -or $bytes[$i+1] -ne $next[$stream]){throw "append order $i"}
        $next[$stream]++
    }
    if($next[0] -ne 32 -or $next[1] -ne 32){throw 'lost appender'}
}
try {
    Start-Fixture
    [AppendProbe]::Test("$Drive\events")
    $null=[IO.Directory]::CreateDirectory("$Drive\items")
    foreach($i in 1..2048){
        if ($i % 128 -eq 0){$null=Assert-Volume}
        [IO.File]::Open("$Drive\items\É$i-ق",'CreateNew').Dispose()
    }
    [IO.File]::OpenRead("$Drive\items\é1-ق").Dispose()
    Test-Names
    Stop-Fixture
    Start-Fixture
    Test-Names
    Stop-Fixture
}finally{if($child -and !$child.HasExited){Stop-Fixture}}
