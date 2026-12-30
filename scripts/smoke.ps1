param($Bin="$PSScriptRoot\..\target\debug",$Root="$env:LOCALAPPDATA\ZDriveTests",$Drive="Z:")
. "$PSScriptRoot\fixture.ps1" @PSBoundParameters -Quota 6GiB
$expected=[byte[]]::new(131072)
[Array]::Fill[byte]($expected,65)
$patch=[byte[]]::new(4096)
[Array]::Fill[byte]($patch,66)
$random=[byte[]]::new(131072)
[Random]::new(231).NextBytes($random)
try {
 Start-Fixture
 $null=Assert-Volume
 $f=[IO.File]::Open("$Drive\pattern.tmp",'CreateNew','ReadWrite','None')
 try{
    $f.Write($expected)
    $f.Position=64512
    $f.Write($patch)
    $patch.CopyTo($expected,64512)
    $f.Flush($true)
 }finally{$f.Dispose()}
 [IO.File]::Move("$Drive\pattern.tmp","$Drive\pattern.bin")
 [IO.File]::WriteAllBytes("$Drive\random.bin",$random)
 [IO.File]::WriteAllBytes("$Drive\empty",@())
 $f=[IO.File]::Open("$Drive\sparse",'CreateNew')
 try{
    $f.SetLength(5GB)
    $f.WriteByte(12)
    $f.Position=5GB-1
    $f.WriteByte(13)
    $f.Flush($true)
 }finally{$f.Dispose()}
 Assert-Volume | ConvertTo-Json -Compress | Tee-Object -FilePath "$evidence\stats.jsonl" -Append
 Stop-Fixture
 Start-Fixture
 foreach($pair in @(@('pattern.bin',$expected),@('random.bin',$random))){
    $buf=[IO.File]::ReadAllBytes("$Drive\$($pair[0])")
    if(![Linq.Enumerable]::SequenceEqual[byte]($buf,$pair[1])){throw "mismatch $($pair[0])"}
 }
 if((Get-Item "$Drive\empty").Length -ne 0){throw "empty file"}
 $f=[IO.File]::OpenRead("$Drive\sparse")
 try{
    if($f.Length -ne 5GB -or $f.ReadByte() -ne 12 -or $f.ReadByte() -ne 0){throw 'sparse head'}
    $f.Position=5GB-1
    if($f.ReadByte() -ne 13){throw 'sparse tail'}
 }finally{$f.Dispose()}
 Stop-Fixture
 'verified'
}finally{
 if($child -and !$child.HasExited){Stop-Fixture}
}


