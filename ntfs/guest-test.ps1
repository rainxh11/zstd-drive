# Windows PowerShell 5.1. Only run in the isolated test guest.
param([Parameter(Mandatory)][string]$ExpectedHash)
$ErrorActionPreference='Stop'
$ProgressPreference='SilentlyContinue'
if($env:COMPUTERNAME -ne 'ZDRIVE-LAB' -or (Get-CimInstance Win32_ComputerSystem).Model -ne 'Virtual Machine'){throw 'Guest only'}
if((Confirm-SecureBootUEFI) -or "$(bcdedit.exe /enum '{current}')" -notmatch 'testsigning\s+Yes'){throw 'Guest not configured for test signing'}
Set-Location $PSScriptRoot
$sys="$PSScriptRoot\ZdFilter.sys"
$exe="$PSScriptRoot\ZstdDrive.exe"
$image="$PSScriptRoot\scratch.vhdx"
$reg='HKLM:\SYSTEM\CurrentControlSet\Services\ZdFilter'
if((Get-FileHash $sys).Hash -ne $ExpectedHash -or (Test-Path $reg) -or (Test-Path $image) -or [IO.DriveInfo]::GetDrives().Name -contains 'R:\'){throw 'Unexpected driver hash, service, disk or letter'}
function Step($message){$line="$(Get-Date -Format o) $message";Add-Content "$PSScriptRoot\run.log" $line;Write-Output $line}
function Get-TestDisk{
    $img=Get-DiskImage -ImagePath $image
    $d=@($img|Get-Disk)
    if(!$img.Attached -or $img.ImagePath -ne $image -or $d.Count -ne 1 -or $d[0].Size -ne 2GB -or $d[0].IsBoot -or $d[0].IsSystem -or $d[0].BusType -ne 'File Backed Virtual'){throw 'Wrong VHDX identity'}
    $d[0]
}
function Attach-Disk([bool]$first){
    $null=Mount-DiskImage -ImagePath $image -NoDriveLetter -Access ReadWrite -PassThru
    $script:attached=$true
    $d=Get-TestDisk
    if($first){
        if($d.PartitionStyle -ne 'RAW'){throw 'Not a blank disk'}
        Initialize-Disk -InputObject $d -PartitionStyle GPT
        $p=New-Partition -DiskPath $d.Path -UseMaximumSize
        $null=Format-Volume -Partition $p -FileSystem NTFS -NewFileSystemLabel ZD030_TEST -Force -Confirm:$false
    }else{$p=Get-Partition -DiskNumber $d.Number | Where-Object Type -eq 'Basic'}
    if(@($p).Count -ne 1){throw 'Wrong partition count'}
    if(!$p.DriveLetter -or [int]$p.DriveLetter -eq 0){Add-PartitionAccessPath -InputObject $p -AccessPath 'R:\'}
    if((Get-Partition -DriveLetter R).DiskNumber -ne $d.Number -or (Get-Volume -DriveLetter R).FileSystemLabel -ne 'ZD030_TEST'){throw 'Wrong volume'}
}
function Status{
    if($proc.HasExited){throw "Worker exit $($proc.ExitCode) $(Get-Content $stderr -Raw)"}
    if(Test-Path .\status.json){Get-Content .\status.json -Raw | ConvertFrom-Json}
}
function Wait-For($condition,[int]$limit=25){
    $until=(Get-Date).AddSeconds($limit)
    do{
        Start-Sleep -Milliseconds 350
        $s=Status
        if($s -and (& $condition)){return}
    }while((Get-Date) -lt $until)
    throw "Timeout $condition $($s | ConvertTo-Json -Depth 8 -Compress) $(Get-Content $stderr -Raw)"
}
function Start-Worker($id){
    $script:stderr="$PSScriptRoot\err-$id.txt"
    if(Test-Path .\status.json){Remove-Item -LiteralPath .\status.json}
    $script:proc=Start-Process -FilePath $exe -ArgumentList '--serve',"$PSScriptRoot" -WindowStyle Hidden -RedirectStandardError $stderr -PassThru
    Wait-For {$s.active -eq 1}
}
function Action($a){
    [IO.File]::WriteAllText("$PSScriptRoot\request.tmp",$a)
    Move-Item -LiteralPath .\request.tmp -Destination .\action.json
}
function Stop-Worker{
    if($proc -and !$proc.HasExited){
        Action '"Stop"'
        if(!$proc.WaitForExit(30000)){throw 'Worker still running'}
        if($proc.ExitCode){throw "Worker exit $($proc.ExitCode)"}
    }
}
function Digest($path){(Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash}
function Tagged($path){([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) -ne 0}
function Run-App([string[]]$Arguments){
    $output="$PSScriptRoot\stdout.txt"
    $child=Start-Process -FilePath $exe -ArgumentList $Arguments -WindowStyle Hidden -RedirectStandardOutput $output -RedirectStandardError "$PSScriptRoot\stderr.txt" -PassThru
    if(!$child.WaitForExit(30000) -or $child.ExitCode){throw "App failed $Arguments $(Get-Content .\stderr.txt -Raw)"}
    Get-Content $output -Raw
}
$shell='HKCU:\Software\Classes\Directory\shell\ZstdDrive030'
if(Test-Path $shell){throw 'An existing Explorer registration would be overwritten'}
$created=$loaded=$attached=$false
try{
    try {
        Run-App @('--install-shell')
        if((Get-Item "$shell\command").GetValue('') -ne ('"'+$exe+'" --flag "%1"')){throw 'Unexpected Explorer command'}
    }finally{Run-App @('--remove-shell')}
    if(Test-Path $shell){throw 'Explorer registration still present'}
    Step 'Explorer directory verb installed, checked and removed'
    Step "Secure Boot off, test signing on. Packaged SHA256 $ExpectedHash"
    $installed=Join-Path ([Environment]::SystemDirectory) "drivers\ZdFilter.sys"
    if(Test-Path $installed){throw "Existing driver file"}
    Run-App @("--install-filter")
    $created=$true
    $loaded=$true
    Step 'Filter loaded, no automatic attachments'
    "create vdisk file=""$image"" type=expandable maximum=2048" | Set-Content .\create.txt -Encoding Ascii
    diskpart.exe /s .\create.txt > .\diskpart.log
    if($LASTEXITCODE -or !(Test-Path $image)){throw 'VHDX creation failed'}
    Attach-Disk $true
    $dir='R:\selected'
    $null=New-Item "$dir\sub" -ItemType Directory -Force
    $a="$dir\sub\sample.txt"
    $b="$dir\live.log"
    $data=[Text.Encoding]::UTF8.GetBytes(('ZstdDrive 030 test. '*419431))
    [IO.File]::WriteAllBytes($a,$data)
    $sha=Digest $a
    $before=Run-App @('--inspect',$a) | ConvertFrom-Json
    [IO.File]::WriteAllBytes("$dir\excluded.MP4",$data)
    [IO.File]::WriteAllBytes('R:\outside.txt',$data)
    [IO.File]::WriteAllBytes("$dir\small.txt",[byte[]](1,2,3))
    $random=New-Object byte[] 1048576
    [Random]::new(11).NextBytes($random)
    [IO.File]::WriteAllBytes("$dir\random.bin",$random)
    $noiseHash=Digest "$dir\random.bin"
    $null=New-Item -ItemType HardLink -Path "$dir\linked.txt" -Target 'R:\outside.txt'
    $unicode="$dir\sub\$([char]0x8cc7)$([char]0x6599).txt"
    [IO.File]::WriteAllBytes($unicode,$data)
    $originalTime=[IO.File]::GetLastWriteTimeUtc($a)
    [IO.File]::WriteAllText("$PSScriptRoot\settings.json",'{"folders":["R:\\selected"],"threads":4,"exclude":"mp4 jpeg zip"}')
    Step "NTFS ready. Original $sha length $($data.Length)"
    Start-Worker 1
    Wait-For {$s.packed -ge 2 -and !$s.task}
    if(!(Tagged $a) -or (Tagged "$dir\excluded.MP4") -or (Tagged 'R:\outside.txt') -or (Tagged "$dir\small.txt")){throw 'Initial policy mismatch'}
    if(!(Tagged $unicode) -or (Tagged "$dir\linked.txt") -or (Tagged "$dir\random.bin") -or (Digest "$dir\random.bin") -ne $noiseHash){throw 'Unicode, hardlink or incompressible policy mismatch'}
    if([IO.File]::GetLastWriteTimeUtc($a) -ne $originalTime){throw 'Compression changed last write time'}
    Step "Initial scan $(Status|ConvertTo-Json -Depth 8 -Compress)"
    $after=Run-App @('--inspect',$a) | ConvertFrom-Json
    if(!$after.tagged -or $after.logical -ne $before.logical -or $after.allocated -ge $before.allocated){throw 'No measurable allocation reduction'}
    Step "Allocation before $($before|ConvertTo-Json -Depth 8 -Compress) after $($after|ConvertTo-Json -Depth 8 -Compress)"
    fltmc.exe instances -f ZdFilter
    [IO.File]::WriteAllBytes($b,$data)
    Wait-For {$s.packed -ge 3 -and $s.hints -gt 0}
    if(!(Tagged $b)){throw 'Cleanup did not compress new file'}
    Step 'Live write compressed after close'
    Stop-Worker
    $blocked=$false
    try{$null=[IO.File]::ReadAllBytes($a)}catch [IO.IOException]{$blocked=$true}
    if(!$blocked -or !(Tagged $a)){throw 'Unavailable worker returned data or lost the tag'}
    Step 'Worker offline, ordinary read failed closed'
    Dismount-DiskImage -ImagePath $image | Out-Null
    $attached=$false
    Attach-Disk $false
    if(!(Tagged $a)){throw 'Missing tag on reattachment'}
    Start-Worker 2
    if((Digest $a.ToUpperInvariant()) -ne $sha -or (Digest $b) -ne $sha){throw 'Recall mismatch'}
    if((Digest $unicode) -ne $sha -or [IO.File]::GetLastWriteTimeUtc($a) -ne $originalTime){throw 'Unicode recall or timestamp mismatch'}
    Wait-For {$s.reads -ge 3}
    if(!(Tagged $a) -or !(Tagged $b) -or !(Tagged $unicode)){throw "Read removed a tag"}
    Step "Reattach and normal open matched $sha $(Status|ConvertTo-Json -Depth 8 -Compress)"
    . "$PSScriptRoot\guest-cache.ps1"
    # Hold the cached reader open across an unaligned overwrite through a
    # separate handle, then verify the persisted index after a worker restart.
    $reader=[IO.FileStream]::new($unicode,'Open','Read','ReadWrite',1)
    try{
        $writer=[IO.File]::Open($unicode,'Open','ReadWrite','ReadWrite')
        try{
            $reader.Position=65533
            $old=$reader.ReadByte()
            $patch=[byte[]](101,102,103,104,105,106,107,108)
            $patch[0]=($old+1) -band 255
            $writer.Position=65533
            $writer.Write($patch,0,$patch.Length)
            $writer.Flush($true)
            $reader.Position=65533
            if($reader.ReadByte() -ne $patch[0]){throw 'Stale block after second handle write'}
            $writer.SetLength(131073)
            $writer.SetLength(262153)
            $writer.Position=327689
            $writer.WriteByte(42)
            $writer.Flush($true)
        }finally{$writer.Dispose()}
    }finally{$reader.Dispose()}
    if(!(Tagged $unicode)){throw 'Offset write lost tag'}
    $expected=New-Object byte[] 327690
    [Array]::Copy($data,$expected,131073)
    [Array]::Copy($patch,0,$expected,65533,$patch.Length)
    $expected[327689]=42
    Stop-Worker
    Start-Worker 4
    if((Status).cache.blocks -ne 0){throw "Stale cache after worker restart"}
    if([Convert]::ToBase64String([IO.File]::ReadAllBytes($unicode)) -cne [Convert]::ToBase64String($expected)){throw 'Persisted block or zero-gap mismatch'}
    Step 'Cross-handle invalidation, boundary write, truncation, growth, gap and worker restart passed'
    [IO.File]::AppendAllText($b,'changed')
    Wait-For {$s.writes -gt 0}
    if(!(Tagged $b)){throw "Append removed tag"}
    if([IO.File]::ReadAllText($b) -cne ([Text.Encoding]::UTF8.GetString($data)+'changed')){throw 'Append mismatch'}
    Action '{"Benchmark":"R:\\selected"}'
    Wait-For {$s.benchmark.Count -eq 2 -or $s.errors -gt 0} 90
    if((Status).errors){throw "I/O errors $((Status).last_error)"}
    Step "Benchmark $(Status|ConvertTo-Json -Depth 8 -Compress)"
    if(!(Status).benchmark[1].access[1].kept_tag){throw "Random read removed tag"}
    Wait-For {(Tagged $a) -and (Tagged $b)}
    Action '{"Restore":"R:\\selected"}'
    Wait-For {$s.active -eq 0 -and $s.cache.blocks -eq 0}
    if((Tagged $a) -or (Tagged $b) -or (Digest $a) -ne $sha -or [Convert]::ToBase64String([IO.File]::ReadAllBytes($unicode)) -cne [Convert]::ToBase64String($expected)){throw 'Unflag mismatch'}
    Step "Restored $(Status|ConvertTo-Json -Depth 8 -Compress)"
    Stop-Worker
    [IO.File]::WriteAllText("$PSScriptRoot\settings.json",'{"folders":["R:\\selected"],"threads":2,"exclude":"mp4 jpeg zip"}')
    Start-Worker 3
    Wait-For {$s.packed -ge 3 -and !$s.task}
    Stop-Worker
    fltmc.exe unload ZdFilter
    if($LASTEXITCODE){throw 'Unload before offline recovery failed'}
    $loaded=$false
    Run-App @('--recover',$dir)
    if((Tagged $a) -or (Tagged $b) -or (Digest $a) -ne $sha){throw 'Offline recovery mismatch'}
    Step 'Offline recovery with the driver unloaded matched the source'
    Step 'WORKLOAD PASSED'
} catch {Step "FAILED $_ $($_.ScriptStackTrace)";throw}
finally{
    try{Stop-Worker}catch{Step "Stop failed $_"}
    if($attached){Dismount-DiskImage -ImagePath $image | Out-Null}
    if($loaded){fltmc.exe unload ZdFilter;if($LASTEXITCODE){throw 'Unload failed'}}
    if($created){sc.exe delete ZdFilter;if($LASTEXITCODE){throw 'Delete failed'}}
    if($created -and (Test-Path $installed) -and (Digest $installed) -eq $ExpectedHash){Remove-Item -LiteralPath $installed}
    Step 'Detached and removed the bundled driver'
}
