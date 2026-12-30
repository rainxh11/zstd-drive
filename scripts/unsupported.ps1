param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug")
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
Add-Type -TypeDefinition @"
using System;
using System.IO;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class UnsupportedProbe {
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool CreateHardLinkW(string link,string file,IntPtr attrs);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool CreateSymbolicLinkW(string link,string file,uint flags);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool DeviceIoControl(SafeFileHandle h,uint code,IntPtr input,int size,byte[] output,int len,out int n,IntPtr ov);
    [DllImport("ntdll.dll")]
    static extern int NtSetEaFile(SafeFileHandle h,IntPtr[] iosb,byte[] ea,int size);
    [DllImport("advapi32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool SetFileSecurityW(string path,uint info,byte[] desc);
    static int Rejected(bool ok,string operation){
        int error=Marshal.GetLastWin32Error();
        if(ok || error==0) throw new IOException(operation+" unexpectedly succeeded");
        return error;
    }
    public static int[] Test(string path,byte[] desc){
        int hard=Rejected(CreateHardLinkW(path+".hard",path,IntPtr.Zero),"hard link");
        int sym=Rejected(CreateSymbolicLinkW(path+".sym",path,2),"symbolic link");
        int acl=Rejected(SetFileSecurityW(path,4,desc),"ACL change");
        using(var f=File.Open(path,FileMode.Open,FileAccess.ReadWrite,FileShare.ReadWrite)){
            byte[] ea={0,0,0,0,0,2,1,0,90,68,0,42};
            int status=NtSetEaFile(f.SafeFileHandle,new IntPtr[2],ea,ea.Length);
            if(status>=0)throw new IOException("EA unexpectedly accepted");
            int n;
            int usn=Rejected(DeviceIoControl(f.SafeFileHandle,0x900eb,IntPtr.Zero,0,new byte[4096],4096,out n,IntPtr.Zero),"USN");
            return new int[]{hard,sym,acl,status,usn};
        }
    }
}
"@
try{
    Start-Fixture
    $name="$Drive\base"
    [IO.File]::WriteAllText($name,$run)
    $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $change=[Security.AccessControl.RawSecurityDescriptor]::new("D:P(A;;FR;;;$sid)")
    $sd=[byte[]]::new($change.BinaryLength)
    $change.GetBinaryForm($sd,0)
    $errors=[UnsupportedProbe]::Test($name,$sd)
    [pscustomobject]@{hardlink=$errors[0];symlink=$errors[1];acl=$errors[2];ea_status=$errors[3];usn=$errors[4]} | ConvertTo-Json | Tee-Object "$evidence\errors.json"
    foreach($component in @('base:secret','trail.','space ','COM1.txt','aux','LPT²','conin$')){
        try{
            [IO.File]::Open("\\?\$Drive\$component",'CreateNew','Write').Dispose()
            throw "created $component"
        }catch [IO.IOException]{}catch [UnauthorizedAccessException]{}
    }
    if([IO.Directory]::GetFileSystemEntries("$Drive\").Count -ne 1){throw 'unexpected entries'}
    $long="$Drive\$('p'*180)\$('q'*160)"
    $null=[IO.Directory]::CreateDirectory($long)
    [IO.File]::WriteAllText("$long\test",$run)
    Stop-Fixture
    Start-Fixture
    if([IO.File]::ReadAllText($name) -ne $run -or [IO.File]::ReadAllText("$long\test") -ne $run){throw 'contents changed'}
    Stop-Fixture
}finally{if($child -and !$child.HasExited){Stop-Fixture}}
