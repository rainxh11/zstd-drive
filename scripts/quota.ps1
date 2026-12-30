param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug")
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin -Quota 128KiB
try{
    Start-Fixture
    $data=[byte[]]::new(128KB)
    [Random]::new(912).NextBytes($data)
    $f=[IO.FileStream]::new("$Drive\limit",[IO.FileMode]::CreateNew,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None,4096,[IO.FileOptions]::WriteThrough)
    try{
        $f.Write($data)
        $f.Flush($true)
        & $cli unmount $Drive --uuid $volume.uuid 2> "$evidence\busy.log"
        if (!$LASTEXITCODE) {throw "unmount while open"}
        $null=Assert-Volume
        try{$f.SetLength($data.Length+1);throw 'quota not enforced'}
        catch [IO.IOException]{if(($_.Exception.HResult -band 65535) -ne 112){throw}}
        $f.Position=0
        $read=[byte[]]::new(128KB)
        $f.ReadExactly($read)
        if(![Linq.Enumerable]::SequenceEqual[byte]($read,$data)){throw "quota changed existing data"}
    }finally{$f.Dispose()}
    Stop-Fixture
    Start-Fixture
    if(![Linq.Enumerable]::SequenceEqual[byte]([IO.File]::ReadAllBytes("$Drive\limit"),$data)){throw "quota mismatch after remount"}
    Stop-Fixture
}finally{if($child -and !$child.HasExited){Stop-Fixture}}
