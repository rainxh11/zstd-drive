#requires -Version 7.2
param([Parameter(Mandatory)] [string]$Drive,
      [string]$Bin="$PSScriptRoot\..\target\debug",
      [string]$Root="$env:LOCALAPPDATA\ZDriveTests",
      [switch]$MountManager)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\fixture.ps1" -Bin $Bin -Drive $Drive -Root $Root -WindowsMetadata -MountManager:$MountManager
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.IO;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class ZdWindowsProbe {
    [DllImport("computecore.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    public static extern uint HcsGrantVmAccess(string id, string path);
    [DllImport("computecore.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    public static extern uint HcsRevokeVmAccess(string id, string path);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern uint GetFinalPathNameByHandleW(SafeFileHandle file, StringBuilder path, uint size, uint flags);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool GetFileInformationByHandle(SafeFileHandle file, [Out] uint[] info);
    public static ulong FileId(string path) {
        using (var handle = File.OpenHandle(path)) {
            var info = new uint[13];
            if (!GetFileInformationByHandle(handle,info)) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            return ((ulong)info[11] << 32) | info[12];
        }
    }
    public static void CheckPath(string path, uint flags) {
        using (var handle = File.OpenHandle(path)) {
            var output = new StringBuilder(4096);
            uint len = GetFinalPathNameByHandleW(handle,output,4096,flags);
            if (len==0 || len>=4096) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            if (!output.ToString().EndsWith(@"\data\probe.vhdx", StringComparison.OrdinalIgnoreCase))
                throw new IOException("Unexpected final path");
        }
    }
}
'@
$file="$Drive\data\probe.vhdx"
$link="$Drive\data\link"
$id=[guid]::NewGuid().ToString()
$haveLink=$false
$failures=@()
try {
    Start-Fixture
    $stats=Assert-Volume
    if(!$stats.windows_metadata -or $stats.mount_manager -ne [bool]$MountManager){throw 'Unexpected mount mode'}
    $null=[IO.Directory]::CreateDirectory("$Drive\data")
    $writer=[IO.FileStream]::new($file,'CreateNew','Write','None',4096,'WriteThrough')
    try {
        $writer.Position=8MB
        $writer.Write([Text.Encoding]::ASCII.GetBytes($run))
        $writer.Flush($true)
    } finally { $writer.Dispose() }
    [ZdWindowsProbe]::CheckPath($file,2)
    $fileId=[ZdWindowsProbe]::FileId($file)
    if(!$fileId){throw 'Missing file ID'}
    [IO.File]::Move($file,"$Drive\data\tmp")
    if([ZdWindowsProbe]::FileId("$Drive\data\tmp") -ne $fileId){throw 'ID changed on rename'}
    [IO.File]::Move("$Drive\data\tmp",$file)
    if($MountManager){
        foreach($mode in 0,1) {
            try { [ZdWindowsProbe]::CheckPath($file,$mode); "Native path mode $mode passed" }
            catch { $failures+=$_.Exception.Message; Write-Warning $_.Exception.Message }
        }
        # Execute only a verified copy of the system utility in the fresh fixture.
        $where="$env:SystemRoot\System32\where.exe"
        [IO.File]::Copy($where,"$Drive\where.exe")
        if((Get-FileHash $where).Hash -ne (Get-FileHash "$Drive\where.exe").Hash){throw 'Executable mismatch'}
        try {
            & "$Drive\where.exe" /Q "$env:SystemRoot\System32:where.exe"
            if($LASTEXITCODE){throw 'Execution failed'}
            'Direct execution passed'
        } catch { $failures+=$_.Exception.Message; Write-Warning $_.Exception.Message }
    }
    $original=(Get-Acl -LiteralPath $file).Sddl
    # Exercise the same grant used for WSL disk attachment, without registering
    # a distribution or starting any virtual machine.
    $result=[ZdWindowsProbe]::HcsGrantVmAccess($id,$file)
    if($result){ throw ('Grant failed {0:X8}' -f $result) }
    $granted=(Get-Acl -LiteralPath $file).Sddl
    if($granted -eq $original -or $granted -notmatch 'S-1-5-83-'){throw 'VM access grant missing'}
    [IO.File]::WriteAllText("$Drive\data\other",'sibling')
    if((Get-Acl -LiteralPath "$Drive\data\other").Sddl -ne $original){throw 'File permission change leaked to sibling'}
    try {
        $null=[IO.File]::CreateSymbolicLink($link,'probe.vhdx')
        $haveLink=$true
    } catch {
        if($MountManager -or ($_.Exception.GetBaseException().HResult -band 65535) -ne 1314){throw}
        'Symlink creation skipped because this token lacks the Windows privilege'
    }
} finally { if($child -and !$child.HasExited){Stop-Fixture} }

Invoke-DriveCli shrink $path --uuid $volume.uuid | Out-Null
try {
    Start-Fixture
    if([ZdWindowsProbe]::FileId($file) -ne $fileId){throw 'ID changed on remount'}
    if((Get-Acl -LiteralPath $file).Sddl -ne $granted){throw 'Grant did not survive shrink and remount'}
    $result=[ZdWindowsProbe]::HcsRevokeVmAccess($id,$file)
    if($result -or (Get-Acl -LiteralPath $file).Sddl -match 'S-1-5-83-'){throw 'Revoke failed'}
    $bytes=[IO.File]::ReadAllBytes($file)
    if($bytes.Length -ne 8MB+36 -or $bytes[8MB-1] -or [Text.Encoding]::ASCII.GetString($bytes,8MB,36) -ne $run){throw 'Sparse write mismatch'}
    if($haveLink){
        if((Get-FileHash $file).Hash -ne (Get-FileHash $link).Hash){throw 'Link read mismatch'}
        $null=[IO.Directory]::CreateSymbolicLink("$Drive\alias",'data')
        if((Get-FileHash $file).Hash -ne (Get-FileHash "$Drive\alias\probe.vhdx").Hash){throw 'Directory link read mismatch'}
        'File and directory symlinks passed'
    }
} finally { if($child -and !$child.HasExited){Stop-Fixture} }
$export="$evidence\export"
$rows=Invoke-DriveCli export $path $export | ConvertFrom-Json
if(!$rows[0].windows.security -or (Test-Path -LiteralPath "$export\data\link") -or
    ($haveLink -and @($rows | Where-Object manifest_only).Count -ne 2)){throw 'Export metadata mismatch'}
'Windows metadata, VM access grant and revoke, write-through, shrink, remount and export passed'
if($failures.Count){throw ($failures -join [Environment]::NewLine)}
