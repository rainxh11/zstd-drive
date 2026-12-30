function Assert-HostPath([string]$Name,[long]$Budget=512MB) {
    if ($Name -notmatch '^[A-Za-z]:\\' -or $Name.Substring(2).Contains(':') -or $Name -match '(?:[. ]\\|[. ]$)'){throw 'plain local path required'}
    $disk=[IO.DriveInfo]::new([IO.Path]::GetPathRoot($Name))
    if ($disk.DriveType -ne 'Fixed' -or $disk.DriveFormat -ne 'NTFS'){throw 'fixed NTFS required'}
    if ($disk.AvailableFreeSpace -lt ([math]::Max(10GB,$disk.TotalSize/20)+$Budget)){throw 'insufficient headroom'}
    $current=$disk.RootDirectory.FullName
    foreach($part in $Name.Substring(3).Split('\',[StringSplitOptions]::RemoveEmptyEntries)){
        $current=[IO.Path]::Combine($current,$part)
        try{
            if ([IO.File]::GetAttributes($current) -band [IO.FileAttributes]::ReparsePoint){throw "reparse point in $Name"}
        }catch [IO.FileNotFoundException] {break} catch [IO.DirectoryNotFoundException] {break}
    }
}
