# Run selected upstream user-mode tests against embedded, disposable MEMFS instances.
# This script never registers, signs, installs or starts a kernel driver.
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$ExpectedDriverHash,
    [Parameter(Mandatory=$true)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$ExpectedTestHash,
    [ValidateSet('Disk','Network')][string[]]$Provider=@('Disk','Network'),
    [string[]]$Case
)
$ErrorActionPreference='Stop'
if($env:COMPUTERNAME -ne 'ZDRIVE-LAB' -or (Get-CimInstance Win32_ComputerSystem).Model -ne 'Virtual Machine'){
    throw 'Use the disposable ZDRIVE-LAB Hyper-V guest'
}
$driver='C:\ZDriveLab\winfsp-rust-x64.sys'
$active=@(Get-CimInstance Win32_SystemDriver -Filter "Name like 'WinFsp+%' AND State='Running'")
if($active.Count -ne 1 -or $active[0].PathName -ne "\??\$driver" -or
    (Get-FileHash -LiteralPath $driver).Hash -ne $ExpectedDriverHash -or
    (Get-AuthenticodeSignature -LiteralPath $driver).Status -ne 'Valid'){throw 'Unexpected driver'}
$test="$PSScriptRoot\winfsp-tests-x64.exe"
if((Get-FileHash -LiteralPath $test).Hash -ne $ExpectedTestHash){throw 'Test binary mismatch'}
$bin=Join-Path $([Environment]::GetFolderPath('ProgramFilesX86')) 'WinFsp\bin'
if(!(Test-Path -LiteralPath "$bin\winfsp-x64.dll")){throw 'Missing WinFsp runtime'}
$cases=@(
    'memfs_test','create_test','create_related_test','create_share_test','create_fileattr_test',
    'getfileinfo_test','setfileinfo_test','getvolinfo_test','setvolinfo_test',
    'getsecurity_test','querydir_test','querydir_buffer_overflow_test',
    'rdwr_noncached_test','rdwr_noncached_overlapped_test','rdwr_cached_test',
    'rdwr_cached_overlapped_test','rdwr_writethru_test','rdwr_mmap_test','rdwr_mixed_test',
    'flush_test','lock_noncached_test','lock_cached_test','rename_test','delete_test',
    'stream_create_test','stream_create_share_test','stream_getstreaminfo_test','setsecurity_test'
)
if($Case){
    foreach($selected in $Case){
        if($cases -cnotcontains $selected){throw "Unknown guest case: $selected"}
    }
    $cases=@($cases | Where-Object {$Case -ccontains $_})
}
$oldPath=$env:Path
$env:Path="$bin;$oldPath"
$failed=@()
$dir=New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ([guid]::NewGuid().ToString()))
try {
    foreach($mode in $Provider){
        foreach($name in $cases){
            $key="$mode-$name"
            if($name -eq 'setsecurity_test' -and $failed -contains "$mode-getsecurity_test"){
                "MEMFS $key skipped after failed security query"
                $failed+=$key
                continue
            }
            $start=[Diagnostics.ProcessStartInfo]::new($test,"--no-abort $name")
            $start.WorkingDirectory=$dir.FullName
            $start.UseShellExecute=$false
            $start.CreateNoWindow=$true
            $start.RedirectStandardOutput=$true
            $start.RedirectStandardError=$true
            $start.EnvironmentVariables.Remove('ZDRIVE_MEMFS_DISK_ONLY')
            $start.EnvironmentVariables.Remove('ZDRIVE_MEMFS_NET_ONLY')
            if($mode -eq 'Disk'){
                $start.EnvironmentVariables['ZDRIVE_MEMFS_DISK_ONLY']='1'
                $marker='MEMFS providers disk=1 net=0'
            } else {
                $start.EnvironmentVariables['ZDRIVE_MEMFS_NET_ONLY']='1'
                $marker='MEMFS providers disk=0 net=1'
            }
            "MEMFS starting $key"
            $process=[Diagnostics.Process]::Start($start)
            try {
                $output=$process.StandardOutput.ReadToEndAsync()
                $errors=$process.StandardError.ReadToEndAsync()
                if(!$process.WaitForExit(60000)){
                    $process.Kill()
                    $null=$process.WaitForExit(5000)
                    throw "MEMFS case timed out: $key, PID $($process.Id)"
                }
                $out=$output.GetAwaiter().GetResult()
                $err=$errors.GetAwaiter().GetResult()
                [IO.File]::WriteAllText("$dir\$key.txt",$out)
                [IO.File]::WriteAllText("$dir\$key.err",$err)
                if($process.ExitCode -ne 0 -or !$err.Contains($marker) -or $out -notmatch "(?m)^$name\.* OK " -or $out -match ' KO\b' -or $out -notmatch '--- COMPLETE ---'){
                    $failed+=$key
                    "MEMFS $key failed ($($process.ExitCode))"
                    Get-Content -LiteralPath "$dir\$key.txt","$dir\$key.err" -Tail 6
                } else {"MEMFS $key OK"}
            } finally {$process.Dispose()}
        }
    }
    $total=$cases.Count*$Provider.Count
    "MEMFS passed $($total-$failed.Count) of $total"
    if($failed.Count){throw "Failed MEMFS cases: $($failed -join ', ')"}
} finally {$env:Path=$oldPath}
