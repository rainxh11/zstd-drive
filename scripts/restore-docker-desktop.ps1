#requires -Version 7.2
# Recover a failed Docker Desktop WSL move. Never unregister a distro or remove a source disk.
[CmdletBinding(SupportsShouldProcess)]
param([Parameter(Mandatory)][string]$Destination)
$ErrorActionPreference = 'Stop'

function Assert-DockerOffline {
    if (Get-Process -Name 'Docker Desktop','com.docker.backend' -ErrorAction SilentlyContinue) {
        throw 'Quit Docker Desktop first with docker desktop stop.'
    }
    $lxss = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Lxss'
    if (Test-Path -LiteralPath $lxss) {
        foreach ($key in Get-ChildItem -LiteralPath $lxss) {
            if ($key.GetValue('DistributionName') -in 'docker-desktop','docker-desktop-data') {
                throw 'Docker is already registered in WSL. Use Docker Desktop to move its disks.'
            }
        }
    }
}

function New-PrivateDirectory([string]$Path) {
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetAccessRuleProtection($true, $false)
    $user = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $acl.SetOwner($user)
    foreach ($sid in $user, [Security.Principal.SecurityIdentifier]::new('S-1-5-18'),
              [Security.Principal.SecurityIdentifier]::new('S-1-5-32-544')) {
        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
            $sid, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
    }
    [IO.FileSystemAclExtensions]::Create([IO.DirectoryInfo]::new($Path), $acl)
}

function Copy-VerifiedDisk([string]$Source, [string]$Target) {
    $reader = [IO.File]::Open($Source, 'Open', 'Read', 'Read')
    try {
        $magic = [byte[]]::new(8)
        if ($reader.Read($magic,0,8) -ne 8 -or [Text.Encoding]::ASCII.GetString($magic) -cne 'vhdxfile') {
            throw "Invalid VHDX header in $Source"
        }
        $reader.Position = 0
        $writer = [IO.File]::Open($Target, 'CreateNew', 'Write', 'None')
        try {
            $reader.CopyTo($writer, 1MB)
            $writer.Flush($true)
        } finally { $writer.Dispose() }
        $reader.Position = 0
        $hash = (Get-FileHash -InputStream $reader -Algorithm SHA256).Hash
        if ($hash -ne (Get-FileHash -LiteralPath $Target -Algorithm SHA256).Hash) {
            throw "Verification failed for $Target"
        }
        "Verified $Source  SHA256 $hash"
    } finally { $reader.Dispose() }
}

Assert-DockerOffline
$settings = Join-Path $env:APPDATA 'Docker\settings-store.json'
$original = [IO.File]::ReadAllText($settings)
$config = $original | ConvertFrom-Json -AsHashtable
$source = $config.CustomWslDistroDir
if (!$config.WslEngineEnabled -or $source -notmatch '^[A-Za-z]:\\(?:[^\\:]+\\)*DockerDesktopWSL$' -or
    [IO.Path]::GetFullPath($source) -ne $source -or
    [IO.DriveInfo]::new($source.Substring(0,1)).DriveFormat -ne 'ZDrive') {
    throw 'Expected a DockerDesktopWSL directory on a mounted ZstdDrive volume.'
}
$legacy = Join-Path (Split-Path -LiteralPath $source) 'wsl'
if ($config.DataFolder -ne $legacy -or
    ((Test-Path -LiteralPath $legacy) -and (Get-ChildItem -LiteralPath $legacy -Force))) {
    throw 'Unexpected Docker data directory. Inspect the disk locations before recovery.'
}
$disks = 'main\ext4.vhdx','disk\docker_data.vhdx'
$files = @(Get-ChildItem -LiteralPath $source -Recurse -Force -File)
if ($files.Count -ne 2 -or ($files | Where-Object { [IO.Path]::GetRelativePath($source, $_.FullName) -notin $disks })) {
    throw 'Expected only the Docker Desktop main and data disks.'
}
if ($Destination -notmatch '^[A-Za-z]:\\[^\\/:*?"<>|]+$' -or $Destination -match '[. ]$' -or
    (Test-Path -LiteralPath $Destination)) {
    throw 'Choose a new top-level directory such as D:\DockerDesktop.'
}
$disk = [IO.DriveInfo]::new($Destination.Substring(0,1))
if ($disk.DriveType -ne 'Fixed' -or $disk.DriveFormat -ne 'NTFS' -or
    $disk.AvailableFreeSpace -lt ($files | Measure-Object Length -Sum).Sum + 1GB) {
    throw 'Use a fixed NTFS drive with space for both disks and at least 1 GiB free afterwards.'
}
if (!$PSCmdlet.ShouldProcess($Destination, "Copy and verify disks from $source and switch Docker Desktop settings")) { return }

$id = [guid]::NewGuid()
$stage = "$Destination-$id"
New-PrivateDirectory $stage
if ([IO.File]::GetAttributes($stage) -band [IO.FileAttributes]'Compressed,Encrypted,ReparsePoint') {
    throw 'Choose a regular NTFS location without compression or encryption.'
}
foreach ($subdir in 'wsl','DockerDesktopWSL\main','DockerDesktopWSL\disk') {
    $null = [IO.Directory]::CreateDirectory("$stage\$subdir")
}
foreach ($relative in $disks) {
    Copy-VerifiedDisk "$source\$relative" "$stage\DockerDesktopWSL\$relative"
}
[IO.Directory]::Move($stage, $Destination)
$config.CustomWslDistroDir = "$Destination\DockerDesktopWSL"
$config.DataFolder = "$Destination\wsl"
$backup = "$settings.$id.bak"
$pending = "$settings.$id.tmp"
$config | ConvertTo-Json -Depth 100 -WarningAction Stop | Set-Content -LiteralPath $pending -Encoding utf8NoBOM -NoNewline
Assert-DockerOffline
if ($original -cne [IO.File]::ReadAllText($settings)) { throw 'Docker settings changed during recovery.' }
[IO.File]::Replace($pending, $settings, $backup)
"Saved original settings to $backup"
"Run docker desktop start, then docker --context desktop-linux info. Keep the original disks in $source."
