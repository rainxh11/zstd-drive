param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug")
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
Add-Type -TypeDefinition @"
using System;
using System.IO;
using System.Text;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class PathProbe {
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
    static extern uint GetFinalPathNameByHandleW(SafeFileHandle h,StringBuilder s,uint n,uint flags);
    public static string Final(string file,uint flags){
        using(var h=File.OpenHandle(file,FileMode.Open,FileAccess.Read,FileShare.ReadWrite|FileShare.Delete)){
            var b=new StringBuilder(32768);
            uint n=GetFinalPathNameByHandleW(h,b,(uint)b.Capacity,flags);
            if(n==0)return "error "+Marshal.GetLastWin32Error();
            if(n>=b.Capacity)throw new IOException("path overflow");
            return b.ToString();
        }
    }
}
"@
function Test-Launch($location,$application,$cwd) {
    $psi=[Diagnostics.ProcessStartInfo]::new($application)
    $psi.CreateNoWindow=$true
    $psi.UseShellExecute=$false
    $psi.RedirectStandardOutput=$true
    $psi.WorkingDirectory=$cwd
    $psi.ArgumentList.Add('features')
    $code=0
    try{
        $proc=[Diagnostics.Process]::Start($psi)
        if(!$proc.WaitForExit(10000)){throw "launch timeout $location"}
        if($proc.ExitCode -or ($proc.StandardOutput.ReadToEnd()|ConvertFrom-Json).format -ne 2){throw "invalid response $location"}
    }catch [ComponentModel.Win32Exception]{
        $code=$_.Exception.NativeErrorCode
        if(!$code){throw}
    }
    [pscustomobject]@{location=$location;error=$code}
}
try{
    Start-Fixture
    $target="$Drive\fixture.exe"
    $local="$evidence\fixture.exe"
    [IO.File]::Copy($cli,$local)
    [IO.File]::Copy($local,$target)
    $hash=(Get-FileHash $local).Hash
    if((Get-FileHash $target).Hash -ne $hash){throw 'copy mismatch'}
    $paths=foreach($flag in 0,1,2,4,8,9,10,12){
        $control=[PathProbe]::Final($local,$flag)
        if ($control.StartsWith("error ")){throw "control path error $control"}
        $result=[PathProbe]::Final($target,$flag)
        [pscustomobject]@{flags=$flag;mounted=if ($result.StartsWith('error ')){$result}else{'resolved'}}
    }
    $null=Assert-Volume
    $nt=[PathProbe]::Final($target,2)
    $runs=@(
        Test-Launch ntfs $local $evidence
        Test-Launch ntfs_with_mounted_cwd $local "$Drive\"
        Test-Launch drive $target $evidence
        Test-Launch drive_with_mounted_cwd $target "$Drive\"
        Test-Launch extended "\\?\$target" $evidence
        if ($nt -match '^\\Device\\Volume\{[a-fA-F0-9-]+\}\\fixture.exe$'){
            $device="\\?\GLOBALROOT$nt"
            if((Get-FileHash -LiteralPath $device).Hash -ne $hash){throw 'device mismatch'}
            Test-Launch device $device $evidence
        }
    )
    [pscustomobject]@{sha256=$hash;paths=$paths;launches=$runs}|ConvertTo-Json -Depth 4 | Tee-Object "$evidence\launch.json"
    if ($runs[0].error){throw 'NTFS launch control failed'}
    if ($runs[2].error){throw "direct launch failed $($runs[2].error)"}
}finally{if($child -and !$child.HasExited){Stop-Fixture}}
