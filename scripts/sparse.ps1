param($Bin="$PSScriptRoot\..\target\debug",$Drive='Z:')
. "$PSScriptRoot\fixture.ps1" -Bin $Bin -Drive $Drive -Quota 100GiB
. "$PSScriptRoot\counters.ps1"
function Measure-Usage([string]$phase,[long]$logical){
    $s=Assert-Volume
    $hostBytes=[ZDriveCounters]::Allocated($path)
    if ($s.format -ne 2 -or $s.latched -or $s.quota -ne 100GB -or $s.logical -ne $logical -or $s.allocated -ne $hostBytes) {
        throw "unexpected stats during $phase $($s|ConvertTo-Json -Compress)"
    }
    if (!([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::SparseFile)) {throw 'not sparse'}
    if ([IO.Directory]::GetFiles([IO.Path]::GetDirectoryName($path)).Count -ne 1){throw 'unexpected additional files'}
    $row=[pscustomobject]@{phase=$phase;quota=$s.quota;logical=$s.logical;allocated=$hostBytes;length=[IO.FileInfo]::new($path).Length}
    $row|Export-Csv -NoTypeInformation -Append "$evidence\usage.csv"
    Write-Host ($row|ConvertTo-Json -Compress)
    $hostBytes
}
function Confirm-Data([string]$name,[byte[]]$expected){
    $actual=[IO.File]::ReadAllBytes("$Drive\$name")
    if(![Linq.Enumerable]::SequenceEqual[byte]($actual,$expected)){throw "mismatched $name"}
}
$random=[byte[]]::new(16MB)
[Random]::new(7341).NextBytes($random)
$small=[byte[]]::new(1MB)
[Array]::Copy($random,$small,1MB)
$repeated=[byte[]]::new(8MB)
[Array]::Fill[byte]($repeated,65)
[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($random))|Set-Content "$evidence\reference.sha256"
try {
    Start-Fixture
    $empty=Measure-Usage empty 0
    if($empty -gt 1MB){throw "unexpected physical reservation"}
    $reported=[IO.DriveInfo]::new("$Drive\").TotalSize
    if ($reported -ne 100GB){throw "WinFsp reported capacity $reported"}
    $file=[IO.File]::Open("$Drive\limit",'CreateNew','ReadWrite','None')
    try {
        $file.Position=100GB-1
        $file.WriteByte(0x5A)
        $file.Flush($true)
    }finally{$file.Dispose()}
    $high=Measure-Usage atCapacity 100GB
    if($high -gt 1MB){throw 'sparse EOF reserved data'}
    Stop-Fixture
    Start-Fixture
    $file=[IO.File]::OpenRead("$Drive\limit")
    try {
        if($file.Length -ne 100GB -or $file.ReadByte() -ne 0){throw 'incorrect length or sparse head'}
        $file.Position=100GB-2
        if($file.ReadByte() -ne 0 -or $file.ReadByte() -ne 0x5A){throw 'high sentinel lost'}
    }finally{$file.Dispose()}
    $null=Assert-Volume
    [IO.File]::Delete("$Drive\limit")
    $null=Measure-Usage highDeleted 0
    [IO.File]::WriteAllBytes("$Drive\text",$repeated)
    $packed=Measure-Usage compressed 8MB
    if ($packed -gt 2MB){throw 'not compressed'}
    [IO.File]::WriteAllBytes("$Drive\random",$random)
    [IO.File]::WriteAllBytes("$Drive\neighbor",$small)
    $grown=Measure-Usage grown 25MB
    if($grown -lt 16MB){throw 'missing allocation'}
    Confirm-Data random $random
    $null=Assert-Volume
    $f=[IO.File]::Open("$Drive\random",'Open','Write','None')
    try {$f.SetLength(1MB);$f.Flush($true)}finally{$f.Dispose()}
    $cut=Measure-Usage truncated 10MB
    if ($grown-$cut -lt 12MB){throw 'truncation did not return space'}
    Confirm-Data random $small
    Confirm-Data neighbor $small
    $null=Assert-Volume
    [IO.File]::WriteAllBytes("$Drive\random",$random)
    $again=Measure-Usage regrown 25MB
    if($again -lt 16MB){throw 'failed to regrow'}
    Confirm-Data random $random
    $null=Assert-Volume
    [IO.File]::Delete("$Drive\random")
    $deleted=Measure-Usage deleted 9MB
    if ($again-$deleted -lt 13MB){throw 'deletion did not return space'}
    Stop-Fixture
    Start-Fixture
    $null=Measure-Usage reopened 9MB
    Confirm-Data neighbor $small
    Confirm-Data text $repeated
    if ([IO.File]::Exists("$Drive\random")){throw 'deleted file returned'}
    foreach($name in 'text','neighbor'){
        $null=Assert-Volume
        [IO.File]::Delete("$Drive\$name")
    }
    if ((Measure-Usage emptyAgain 0) -gt 1MB){throw 'excess allocation after final delete'}
    Stop-Fixture
    "sparse growth and reclaim verified"
}finally{if($child -and !$child.HasExited){Stop-Fixture}}
