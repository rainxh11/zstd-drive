# Windows PowerShell 5.1 in the disposable guest. Never run a candidate driver on the host.
[CmdletBinding()]
param([ValidateRange(1,8)][int]$Rounds=3, [ValidateRange(32,1024)][int]$MiB=256,
      [ValidateRange(1,8)][int]$Writers=1, [switch]$ExerciseUpdates, [switch]$RustDriver,
      [ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$ExpectedDriverHash)
$ErrorActionPreference='Stop'
$ProgressPreference='SilentlyContinue'
if($env:COMPUTERNAME -ne 'ZDRIVE-LAB' -or
   (Get-CimInstance Win32_ComputerSystem).Model -ne 'Virtual Machine'){
    throw 'This test is restricted to the ZDRIVE-LAB Hyper-V guest.'
}
if($Rounds*$MiB*$Writers -gt 8192){throw 'Limit test data to 8 GiB'}
if(($ExerciseUpdates -or $RustDriver) -and !$ExpectedDriverHash){throw 'Pin the signed test image for Rust and extended workloads'}
if(!('ZDriveVhdWriters' -as [type])){Add-Type -Path "$PSScriptRoot\VhdWriters.cs"}
$base='C:\ZDriveLab'
$sys=if($RustDriver){"$base\winfsp-rust-x64.sys"}else{"$base\winfsp-x64.sys"}
$driver=@(Get-CimInstance Win32_SystemDriver -Filter "Name like 'WinFsp+%' AND State='Running'")
if($driver.Count -ne 1 -or $driver[0].PathName -ne "\??\$sys" -or
   (Get-AuthenticodeSignature $sys).Status -ne 'Valid'){throw 'Expected the running test-signed guest driver'}
$driverHash=(Get-FileHash -LiteralPath $sys).Hash
if($ExpectedDriverHash -and $driverHash -ne $ExpectedDriverHash){throw 'Unexpected test image hash'}
$cli="$base\zdrive.exe"
$exe="$base\zd-windows.exe"
$run=[guid]::NewGuid().ToString()
$dir="$base\runs\$run"
$null=New-Item -ItemType Directory -Path $dir
$path="$dir\private\guest.zdrive"
$image="X:\$run.vhdx"
$log="$dir\result.log"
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
       !$stats.mount_manager -or !$stats.windows_metadata -or $stats.latched){throw 'Unexpected mount identity or I/O error'}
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
}
function Stop-Outer{
    Assert-Owner
    $limit=(Get-Date).AddSeconds(30)
    do{
        $result=& $cli unmount X: --uuid $volume.uuid 2>&1
        if(!$LASTEXITCODE){break}
        if((Get-Date) -gt $limit -or "$result" -notmatch 'busy'){throw "Unmount failed $result"}
        Start-Sleep -Milliseconds 400
    }while($true)
    if(!$child.WaitForExit(30000) -or $child.ExitCode -or (Test-Path X:\)){throw 'Unmount not confirmed'}
    $checked=Invoke-Cli check $path --full|ConvertFrom-Json
    if(!$checked.full -or $checked.orphans){throw 'Offline check failed'}
    Write-Step "Offline full check: $($checked.chunks) chunks, $($checked.orphans) orphans"
}
function Get-TestDisk {
    $img=Get-DiskImage -ImagePath $image
    if(!$img.Attached -or $img.ImagePath -ne $image -or $img.Size -ne 12GB){throw "Wrong attachment $($img.ImagePath) size $($img.Size)"}
    $disk=@($img|Get-Disk)
    if($disk.Count -ne 1 -or $disk[0].IsBoot -or $disk[0].IsSystem -or
       $disk[0].BusType -ne 'File Backed Virtual' -or $disk[0].Size -ne 12GB){throw 'Unexpected disk identity'}
    $disk[0]
}
function Assert-Inner {
    $disk=Get-TestDisk
    if((Get-Partition -DriveLetter R).DiskNumber -ne $disk.Number -or (Get-Volume -DriveLetter R).FileSystemLabel -ne 'ZDRIVE_TEST'){throw 'Unexpected NTFS mapping'}
}
function Test-Data {
    foreach($key in $hashes.Keys){
        if((Get-FileHash -LiteralPath "R:\$key" -Algorithm SHA256).Hash -ne $hashes[$key]){throw "SHA256 mismatch for $key"}
    }
    Write-Step "Verified $($hashes.Count) file(s) by SHA256"
}
if([IO.DriveInfo]::GetDrives().Name -contains 'R:\' -or [IO.DriveInfo]::GetDrives().Name -contains 'X:\'){throw 'R: or X: in use'}
if((Get-PSDrive C).Free -lt 18GB){throw 'Not enough free space'}
$hashes=@{}
$attached=$false
$child=$null
try {
    Write-Step "Run $run $driverHash updates=$ExerciseUpdates"
    $volume=Invoke-Cli create $path --quota 20GiB --level 1 --chunk 64KiB --windows-metadata|ConvertFrom-Json
    if(!$volume.uuid){throw 'Missing container ID'}
    $seed="$dir\blank.vhdx"
    "create vdisk file=""$seed"" type=expandable maximum=12288"|Set-Content -Encoding Ascii "$dir\create.txt"
    & diskpart.exe /s "$dir\create.txt" > "$dir\diskpart.log"
    if($LASTEXITCODE -or !(Test-Path $seed)){throw 'Could not create dynamic VHDX'}
    for($pass=0;$pass -le $Rounds;$pass++){
        Start-Outer $pass
        if(!$pass){[IO.File]::Copy($seed,$image,$false)}
        $before=(Get-Item -LiteralPath $image).Length
        Write-Step "Pass $pass attaching dynamic VHDX of $before bytes"
        $null=Mount-DiskImage -ImagePath $image -NoDriveLetter -Access ReadWrite -PassThru
        $attached=$true
        $disk=Get-TestDisk
        if(!$pass){
            if($disk.PartitionStyle -ne 'RAW'){throw 'Expected a new blank VHDX'}
            Initialize-Disk -InputObject $disk -PartitionStyle GPT
            $part=New-Partition -DiskPath $disk.Path -UseMaximumSize
            $null=Format-Volume -Partition $part -FileSystem NTFS -NewFileSystemLabel ZDRIVE_TEST -Force -Confirm:$false
        }else{
            $part=Get-Partition -DiskNumber $disk.Number | Where-Object Type -eq 'Basic'
            if(@($part).Count -ne 1){throw 'Expected one test data partition'}
        }
        if(!$part.DriveLetter -or [int]$part.DriveLetter -eq 0){Add-PartitionAccessPath -InputObject $part -AccessPath 'R:\'}
        Assert-Inner
        if($pass){Test-Data}
        if($pass -lt $Rounds){
            Write-Step "Writing $MiB MiB per file with $Writers concurrent writers"
            $files=[string[]]@(for($i=0;$i -lt $Writers;$i++){"R:\batch-$pass-$i.bin"})
            $expected=[ZDriveVhdWriters]::Write($files,$pass,$MiB)
            for($i=0;$i -lt $files.Length;$i++){
                $hashes[[IO.Path]::GetFileName($files[$i])]=$expected[$i]
            }
            if($ExerciseUpdates){
                Assert-Owner
                Assert-Inner
                Write-Step 'Truncate, extend, read, overwrite, map, flush and rename'
                $updates=[string[]]@(for($i=0;$i -lt $Writers;$i++){"R:\updates-$pass-$i.bin"})
                $digests=[ZDriveVhdWriters]::Update($updates,$pass)
                for($i=0;$i -lt $updates.Length;$i++){
                    $hashes[[IO.Path]::GetFileName($updates[$i])]=$digests[$i]
                }
            }
            Test-Data
        }
        Assert-Inner
        $null=Dismount-DiskImage -ImagePath $image
        $attached=$false
        $after=(Get-Item -LiteralPath $image).Length
        Write-Step "Detached, VHDX length $after"
        if($pass -lt $Rounds -and $after -le $before){throw 'No VHDX expansion observed'}
        Stop-Outer
    }
    if((Get-FileHash -LiteralPath $sys).Hash -ne $driverHash){throw 'Driver image changed during test'}
    Write-Step 'PASS'
} catch {
    Write-Step "Failed at $($_.InvocationInfo.ScriptLineNumber): $($_.Exception.Message)"
    throw
} finally {
    if($attached){$null=Dismount-DiskImage -ImagePath $image}
    if($child -and !$child.HasExited -and (Test-Path X:\)){Stop-Outer}
}
