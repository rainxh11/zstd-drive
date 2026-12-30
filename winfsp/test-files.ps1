# Windows PowerShell 5.1. Run only in the disposable Hyper-V guest.
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$ExpectedDriverHash,
    [switch]$ManyHandles
)
$ErrorActionPreference='Stop'
$ProgressPreference='SilentlyContinue'
if($env:COMPUTERNAME -ne 'ZDRIVE-LAB' -or
   (Get-CimInstance Win32_ComputerSystem).Model -ne 'Virtual Machine'){
    throw 'This test is restricted to the ZDRIVE-LAB Hyper-V guest.'
}
$base='C:\ZDriveLab'
$sys="$base\winfsp-rust-x64.sys"
$driver=@(Get-CimInstance Win32_SystemDriver -Filter "Name like 'WinFsp+%' AND State='Running'")
if($driver.Count -ne 1 -or $driver[0].PathName -ne "\??\$sys" -or
   (Get-AuthenticodeSignature $sys).Status -ne 'Valid'){
    throw 'Expected the running test-signed Rust guest driver'
}
$driverHash=(Get-FileHash -LiteralPath $sys -Algorithm SHA256).Hash
if($driverHash -ne $ExpectedDriverHash){throw 'Unexpected test image hash'}
if([IO.DriveInfo]::GetDrives().Name -contains 'X:\'){throw 'X: in use'}
if((Get-PSDrive C).Free -lt 2GB){throw 'Not enough free space'}
if(!('ZDriveFileStreams' -as [type])){
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;
public static class ZDriveFileStreams {
    [DllImport("advapi32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool SetFileSecurity(string path, uint information, byte[] descriptor);
    public static void SetDacl(string path, byte[] descriptor) {
        const uint DACL_SECURITY_INFORMATION = 4;
        if (!SetFileSecurity(path,DACL_SECURITY_INFORMATION,descriptor)) throw new Win32Exception();
    }
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern SafeFileHandle CreateFile(string path, uint access, uint share, IntPtr security,
        uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool WriteFile(SafeFileHandle file, byte[] data, int count, out int written, IntPtr overlapped);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool ReadFile(SafeFileHandle file, byte[] data, int count, out int read, IntPtr overlapped);
    public static SafeFileHandle Open(string path, uint access, uint share, uint disposition) {
        SafeFileHandle h=CreateFile(path,access,share,IntPtr.Zero,disposition,0,IntPtr.Zero);
        if (h.IsInvalid) { int e=Marshal.GetLastWin32Error(); h.Dispose(); throw new Win32Exception(e); }
        return h;
    }
    public static void Write(string path, string value) {
        byte[] data=Encoding.UTF8.GetBytes(value); int n;
        using (SafeFileHandle h=Open(path,0x40000000,0,2)) {
            if (!WriteFile(h,data,data.Length,out n,IntPtr.Zero)) throw new Win32Exception();
            if (n!=data.Length) throw new InvalidOperationException("Short stream write");
        }
    }
    public static string Read(string path) {
        byte[] data=new byte[256]; int n;
        using (SafeFileHandle h=Open(path,0x80000000,7,3)) {
            if (!ReadFile(h,data,data.Length,out n,IntPtr.Zero)) throw new Win32Exception();
            return Encoding.UTF8.GetString(data,0,n);
        }
    }
}
'@
}

$cli="$base\zdrive.exe"
$exe="$base\zd-windows.exe"
$run=[guid]::NewGuid().ToString()
$dir="$base\runs\$run"
$null=New-Item -ItemType Directory -Path $dir
$path="$dir\private\guest.zdrive"
$log="$dir\result.log"
$child=$null
$volume=$null
$mounted=$false
function Write-Step([string]$message){
    $line="$(Get-Date -Format o) $message"
    Add-Content -LiteralPath $log -Value $line
    Write-Output $line
}
function Invoke-Cli {
    $output=& $cli @args
    if($LASTEXITCODE){throw "zdrive $($args[0]) failed with $LASTEXITCODE"}
    $output
}
function Assert-Owner {
    $stats=Invoke-Cli stats X: --json | ConvertFrom-Json
    if($child.HasExited -or $stats.pid -ne $child.Id -or $stats.uuid -ne $volume.uuid -or
       !$stats.mount_manager -or !$stats.windows_metadata -or $stats.latched){
        throw 'Unexpected mount identity or I/O error'
    }
}
function Start-Outer([int]$pass){
    if([IO.DriveInfo]::GetDrives().Name -contains 'X:\'){throw 'X: in use'}
    $script:child=Start-Process -FilePath $exe -ArgumentList 'mount',$path,'X:','--mount-manager' -PassThru -WindowStyle Hidden -RedirectStandardError "$dir\stderr-$pass.txt" -RedirectStandardOutput "$dir\stdout-$pass.txt"
    $limit=(Get-Date).AddSeconds(45)
    while(!(Test-Path X:\)){
        if($child.HasExited -or (Get-Date) -gt $limit){throw "Mount failed. $(Get-Content "$dir\stderr-$pass.txt" -Raw)"}
        Start-Sleep -Milliseconds 250
    }
    Assert-Owner
    $script:mounted=$true
}
function Stop-Outer {
    Assert-Owner
    $limit=(Get-Date).AddSeconds(30)
    do {
        $result=& $cli unmount X: --uuid $volume.uuid 2>&1
        if(!$LASTEXITCODE){break}
        if((Get-Date) -gt $limit -or "$result" -notmatch 'busy'){throw "Unmount failed $result"}
        Start-Sleep -Milliseconds 400
    } while($true)
    if(!$child.WaitForExit(30000) -or $child.ExitCode -or (Test-Path X:\)){throw 'Unmount not confirmed'}
    $script:mounted=$false
    $checked=Invoke-Cli check $path --full | ConvertFrom-Json
    if(!$checked.full -or $checked.orphans){throw 'Offline full check failed'}
    Write-Step "Offline full check: $($checked.chunks) chunks, $($checked.orphans) orphans"
}
function Assert-Equal($actual,$expected,[string]$message){
    if($actual -cne $expected){throw "$message (actual: $actual; expected: $expected)"}
}
function Assert-ShareDenied([string]$name){
    $opened=$null
    try {
        try {$opened=[ZDriveFileStreams]::Open($name,2147483648,7,3)}
        catch {
            $cause=$_.Exception
            while($cause.InnerException){$cause=$cause.InnerException}
            if($cause -is [ComponentModel.Win32Exception] -and $cause.NativeErrorCode -eq 32){return}
            throw
        }
        throw "Expected sharing violation for $name"
    } finally {if($opened){$opened.Dispose()}}
}
function Assert-Acl([string]$name,[string]$sid){
    $rules=(Get-Acl -LiteralPath $name).GetAccessRules($true,$false,[Security.Principal.SecurityIdentifier])
    $matches=@($rules | Where-Object {
        $_.IdentityReference.Value -eq $sid -and
        $_.AccessControlType -eq [Security.AccessControl.AccessControlType]::Allow -and
        ($_.FileSystemRights -band [Security.AccessControl.FileSystemRights]::ReadData)
    })
    if(!$matches.Count){throw 'Explicit ACL rule missing on readback'}
}
function Verify-Persistent {
    Assert-Owner
    Assert-Equal (Get-FileHash -LiteralPath 'X:\renamed.bin' -Algorithm SHA256).Hash $script:digest 'File digest mismatch'
    Assert-Equal ([ZDriveFileStreams]::Read('X:\sharing.bin')) 'shared content' 'Shared file readback mismatch'
    Assert-Acl 'X:\renamed.bin' $script:sid
    if(Test-Path -LiteralPath 'X:\deleted.txt'){throw 'Deleted file returned'}
    $actual=@([IO.Directory]::EnumerateFiles('X:\names') | ForEach-Object {[IO.Path]::GetFileName($_)} | Sort-Object)
    if($actual.Count -ne $script:names.Count){throw "Directory entry count mismatch: $($actual.Count)"}
    for($i=0;$i -lt $actual.Count;$i++){
        Assert-Equal $actual[$i] $script:names[$i] "Directory entry $i mismatch"
    }
    Write-Step "Verified digest, shared file, ACL, deletion and $($actual.Count) directory entries"
}

try {
    Write-Step "Run $run driver=$driverHash manyHandles=$ManyHandles"
    $volume=Invoke-Cli create $path --quota 1GiB --level 1 --chunk 64KiB --windows-metadata | ConvertFrom-Json
    if(!$volume.uuid){throw 'Missing container ID'}
    Start-Outer 0
    Write-Step 'Writing and flushing concurrent handles, checking byte-range locks'
    $file='X:\data.bin'
    $data=New-Object byte[] (2MB)
    $random=New-Object Random 9147
    $random.NextBytes($data)
    $stream=[IO.File]::Open($file,[IO.FileMode]::CreateNew,[IO.FileAccess]::ReadWrite,[IO.FileShare]::ReadWrite)
    try {
        $stream.Write($data,0,$data.Length)
        $stream.Flush($true)
        # Independently opened handles submit writes concurrently to disjoint ranges.
        $other=[IO.File]::Open($file,[IO.FileMode]::Open,[IO.FileAccess]::ReadWrite,[IO.FileShare]::ReadWrite)
        try {
            $a=New-Object byte[] 4096; $b=New-Object byte[] 4096
            for($i=0;$i -lt 4096;$i++){$a[$i]=0x35;$b[$i]=0xA6}
            $stream.Position=4096; $other.Position=8192
            $one=$stream.BeginWrite($a,0,$a.Length,$null,$null)
            $two=$other.BeginWrite($b,0,$b.Length,$null,$null)
            $stream.EndWrite($one); $other.EndWrite($two)
            $stream.Flush($true); $other.Flush($true)
            $stream.Lock(16384,4096)
            try {
                $conflict=$false
                try {$other.Lock(16384,4096)} catch [IO.IOException] {$conflict=$true}
                if(!$conflict){$other.Unlock(16384,4096); throw 'Conflicting byte lock succeeded'}
            } finally {$stream.Unlock(16384,4096)}
        } finally {$other.Dispose()}
    } finally {$stream.Dispose()}
    # A mapped update forces a paging path and is flushed before readback.
    Write-Step 'Writing through a mapped view and checking persisted bytes'
    $map=[IO.MemoryMappedFiles.MemoryMappedFile]::CreateFromFile($file,[IO.FileMode]::Open,[System.Management.Automation.Language.NullString]::Value,0,[IO.MemoryMappedFiles.MemoryMappedFileAccess]::ReadWrite)
    try {
        $view=$map.CreateViewAccessor(32768,4096,[IO.MemoryMappedFiles.MemoryMappedFileAccess]::ReadWrite)
        try {$view.Write(0,[int]0x12345678); $view.Flush()} finally {$view.Dispose()}
    } finally {$map.Dispose()}
    $check=[IO.File]::OpenRead($file)
    try {
        $check.Position=4096; $buf=New-Object byte[] 8192
        $offset=0
        while($offset -lt $buf.Length){$n=$check.Read($buf,$offset,$buf.Length-$offset); if(!$n){throw 'Short read'}; $offset+=$n}
        for($i=0;$i -lt 4096;$i++){if($buf[$i] -ne 0x35 -or $buf[$i+4096] -ne 0xA6){throw 'Concurrent write mismatch'}}
        $check.Position=32768; $word=New-Object byte[] 4
        if($check.Read($word,0,4) -ne 4 -or [BitConverter]::ToInt32($word,0) -ne 0x12345678){throw 'Mapped update mismatch'}
    } finally {$check.Dispose()}
    Write-Step 'Renaming, checking share modes and deletion'
    [IO.File]::Move($file,'X:\renamed.bin')
    $digest=(Get-FileHash -LiteralPath 'X:\renamed.bin' -Algorithm SHA256).Hash
    # ZstdDrive advertises no named streams. Exercise the default data stream here.
    [ZDriveFileStreams]::Write('X:\sharing.bin','shared content')
    $reader=[ZDriveFileStreams]::Open('X:\sharing.bin',2147483648,0,3)
    try {Assert-ShareDenied 'X:\sharing.bin'} finally {$reader.Dispose()}
    $reader=[ZDriveFileStreams]::Open('X:\sharing.bin',2147483648,1,3)
    try {
        $reader2=[ZDriveFileStreams]::Open('X:\sharing.bin',2147483648,1,3)
        $reader2.Dispose()
    } finally {$reader.Dispose()}
    [IO.File]::WriteAllText('X:\deleted.txt','disposable')
    [IO.File]::Delete('X:\deleted.txt')
    Write-Step 'Checking ACL persistence'
    # A synthetic SID makes the new ACE distinct from the volume owner's existing rights.
    $sid='S-1-5-21-3231451291-1534264532-1758964208-19001'
    $acl=Get-Acl -LiteralPath 'X:\renamed.bin'
    $identity=New-Object Security.Principal.SecurityIdentifier($sid)
    $rule=New-Object Security.AccessControl.FileSystemAccessRule($identity,[Security.AccessControl.FileSystemRights]::ReadData,[Security.AccessControl.AccessControlType]::Allow)
    $acl.AddAccessRule($rule)
    # Ask for just the supported discretionary ACL, without audit or integrity metadata.
    [ZDriveFileStreams]::SetDacl('X:\renamed.bin',$acl.GetSecurityDescriptorBinaryForm())
    Assert-Acl 'X:\renamed.bin' $sid
    Write-Step 'Creating 800 Unicode file names'
    $null=New-Item -ItemType Directory -Path 'X:\names'
    $unicode=-join @([char]0x00E9,[char]0x4E2D,[char]0x03A9)
    $names=@(for($i=0;$i -lt 800;$i++){
        $name=('item-{0:D4}-{1}.txt' -f $i,$unicode)
        [IO.File]::WriteAllText("X:\names\$name",[string]$i)
        $name
    })
    $names=@($names | Sort-Object)
    if($ManyHandles){
        Write-Step 'Opening 4100 distinct files simultaneously'
        $null=New-Item -ItemType Directory -Path 'X:\handles'
        $handles=New-Object 'System.Collections.Generic.List[System.IO.FileStream]'
        try {
            for($i=0;$i -lt 4100;$i++){
                $name=('X:\handles\h-{0:D4}' -f $i)
                $handles.Add([IO.File]::Open($name,[IO.FileMode]::CreateNew,[IO.FileAccess]::ReadWrite,[IO.FileShare]::ReadWrite))
                if(($i+1)%512 -eq 0){Write-Step "Opened $($handles.Count) files"}
            }
            Assert-Equal $handles.Count 4100 'Handle count mismatch'
        } finally {foreach($handle in $handles){$handle.Dispose()}}
    }
    Verify-Persistent
    Stop-Outer
    Start-Outer 1
    Verify-Persistent
    Stop-Outer
    if((Get-FileHash -LiteralPath $sys -Algorithm SHA256).Hash -ne $driverHash){throw 'Driver image changed during test'}
    Write-Step 'PASS'
} catch {
    Write-Step "Failed at $($_.InvocationInfo.ScriptLineNumber): $($_.Exception.Message)"
    throw
} finally {
    if($mounted -and $child -and !$child.HasExited -and (Test-Path X:\)){Stop-Outer}
}
