# Run upstream MEMFS and direct volume tests against disposable guest devices.
# This script never registers, signs, installs or starts a kernel driver.
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$ExpectedDriverHash,
    [Parameter(Mandatory=$true)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$ExpectedTestHash,
    [ValidateSet('Disk','Network')][string[]]$Provider=@('Disk','Network'),
    [switch]$Extended,
    [switch]$StockReference,
    [string[]]$Case
)
$ErrorActionPreference='Stop'
if($env:COMPUTERNAME -ne 'ZDRIVE-LAB' -or (Get-CimInstance Win32_ComputerSystem).Model -ne 'Virtual Machine'){
    throw 'Use the disposable ZDRIVE-LAB Hyper-V guest'
}
$driver='C:\ZDriveLab\winfsp-rust-x64.sys'
$active=@(Get-CimInstance Win32_SystemDriver -Filter "Name like 'WinFsp+%' AND State='Running'")
if($StockReference){
    # Run the same client after restoring the original side-by-side service.
    if($active.Count -ne 1 -or !(Confirm-SecureBootUEFI) -or
        (bcdedit.exe /enum '{current}' | Select-String 'testsigning\s+Yes') -or
        $active[0].Name -notmatch '^WinFsp\+(\d{8}T\d{6}Z)$'){throw 'Expected restored guest'}
    $driver=Join-Path $([Environment]::GetFolderPath('ProgramFilesX86')) "WinFsp\SxS\sxs.$($Matches[1])\bin\winfsp-x64.sys"
}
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
$extra=@(
    'mount_invalid_test','mount_open_device_test','mount_create_volume_v0_test',
    'mount_create_volume_test','mount_volume_cancel_test','mount_volume_transact_test',
    'mount_preflight_test','wsl_stat_test','lx_metadata_test','batch_share_test',
    'create_readonlydir_test','create_allocation_test','create_sd_test','create_notraverse_test',
    'create_backup_test','create_restore_test','create_curdir_test','create_namelen_test','create_pid_test',
    'getfileattr_test','getfileinfo_name_test','delete_access_test','delete_pending_test','delete_mmap_test',
    'delete_standby_test','delete_ex_test','rename_backslash_test','rename_open_test','rename_caseins_test',
    'rename_flipflop_test','rename_mmap_test','rename_standby_test','rename_ex_test','rename_pid_test',
    'query_winfsp_test','devctl_test','flush_volume_test','rdwr_cached_append_test',
    'rdwr_writethru_append_test','rdwr_writethru_overlapped_test','lock_noncached_overlapped_test',
    'lock_cached_overlapped_test','ea_create_test','ea_overwrite_test','ea_getset_test',
    'reparse_guid_test','reparse_nfs_test','reparse_symlink_test','reparse_symlink_relative_test',
    'stream_create_overwrite_test','stream_create_related_test','stream_create_sd_test',
    'stream_getfileinfo_test','stream_setfileinfo_test','stream_delete_test','stream_delete_pending_test',
    'stream_rename_flipflop_test','stream_getsecurity_test','stream_setsecurity_test',
    'exec_test','exec_delete_test','exec_rename_test','exec_rename_dir_test',
    'volpath_test','volpath_mount_test','querydir_namelen_test','dirnotify_test','stream_dirnotify_test',
    'notify_invalid_test','notify_abandon_test','notify_abandon_rename_test','notify_multiple_end_test',
    'notify_change_test','notify_open_change_test','notify_dirnotify_test','notify_rename_race_test',
    'security_stress_meta_test','querydir_expire_cache_test','stream_getstreaminfo_expire_cache_test',
    'querydir_nodup_test','querydir_single_test','oplock_level1_test','oplock_level2_test',
    'oplock_batch_test','oplock_filter_test','oplock_rwh_test','oplock_rw_test','oplock_rh_test',
    'oplock_r_test','oplock_not_granted_test','timeout_pending_test','timeout_transact_test'
)
if($Extended -or $Case){$cases+=$extra}
if($Case){
    foreach($selected in $Case){
        if($cases -cnotcontains $selected){throw "Unknown guest case: $selected"}
    }
    # Keep the requested execution order when isolating interactions between cases.
    $cases=@($Case | Select-Object -Unique)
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
            # tlib requires '+' to select optional cases by exact name.
            $start=[Diagnostics.ProcessStartInfo]::new($test,"--no-abort +$name")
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
                if(!$process.WaitForExit(120000)){
                    try {
                        "MEMFS timeout $key CPU seconds $($process.TotalProcessorTime.TotalSeconds) threads $($process.Threads.Count)"
                    } finally {
                        if(!$process.HasExited){$process.Kill()}
                        if(!$process.WaitForExit(5000)){"MEMFS $key did not exit after termination request"}
                    }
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
