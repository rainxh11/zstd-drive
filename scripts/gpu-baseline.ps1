param($Bin="$PSScriptRoot\..\artifacts\zdrive-189b1e8-x64",$Drive="Z:",$Level=3)
. "$PSScriptRoot\fixture.ps1" -Bin $Bin -Drive $Drive -Level $Level
$data=[byte[]]::new(196625)
[Random]::new(231).NextBytes($data)
[Array]::Fill[byte]($data,42,0,65536)
[Array]::Clear($data,65536,65536)
$hash=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($data))
try {
    Start-Fixture
    $file="$Drive\mixed.bin"
    $cpu=$child.TotalProcessorTime
    [IO.File]::WriteAllBytes($file,$data)
    $s=[IO.File]::Open($file,'Open','ReadWrite','Read')
    try {
        $s.Flush($true)
        $buf=[byte[]]::new($data.Length)
        $times=foreach($i in 0..100) {
            $s.Position=0
            $watch=[Diagnostics.Stopwatch]::StartNew()
            $s.ReadExactly($buf)
            $watch.Elapsed.TotalMicroseconds
            if([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($buf)) -ne $hash){throw 'hash mismatch'}
        }
    } finally {$s.Dispose()}
    $sorted=$times[1..100]|Sort-Object
    @{cpu_ms=($child.TotalProcessorTime-$cpu).TotalMilliseconds;hash=$hash;cold_us=$times[0];p50_us=$sorted[49];p99_us=$sorted[98];stats=Assert-Volume}|ConvertTo-Json -Depth 4|Tee-Object "$evidence\baseline.json"
    Stop-Fixture
    Start-Fixture
    if((Get-FileHash $file).Hash -ne $hash){throw 'restart mismatch'}
} finally {if($child -and !$child.HasExited){Stop-Fixture}}
