param([Parameter(Mandatory)]$Bin,$Drive='Z:',$CpuBin=$Bin)
. "$PSScriptRoot\fixture.ps1" -Bin $Bin -Drive $Drive -Gpu shadow -Adaptive
$bytes=[byte[]]::new(16MB)
[Array]::Fill[byte]($bytes,73)
$hash=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
$file="$Drive\verify.bin"
try {
    Start-Fixture
    [IO.File]::WriteAllBytes($file,$bytes)
    Stop-Fixture
    Start-Fixture
    $received=[IO.File]::ReadAllBytes($file)
    if([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($received)) -ne $hash){throw 'Mismatch'}
    Start-Sleep -Milliseconds 1300
    $stats=Assert-Volume
    $stats | ConvertTo-Json -Depth 4|Tee-Object "$evidence\shadow.json"
    if($stats.gpu.active -ne 'shadow' -or $stats.gpu.batches -lt 1){throw 'No verified shadow batch'}
    if($stats.read_bytes -lt $bytes.Length){throw 'Missing read throughput'}
    Stop-Fixture
    $hostExe="$CpuBin\zd-windows.exe"
    $cli="$CpuBin\zdrive.exe"
    $Gpu='off'
    $Adaptive=$false
    Start-Fixture
    if((Get-FileHash $file).Hash -ne $hash){throw 'CPU rollback mismatch'}
    $f=[IO.File]::OpenWrite($file)
    try{$f.SetLength(65000);$f.Position=0;$f.WriteByte(9);$f.Flush($true)}finally{$f.Dispose()}
    Stop-Fixture
    Start-Fixture
    $after=[IO.File]::ReadAllBytes($file)
    if($after.Length -ne 65000 -or $after[0] -ne 9 -or $after[64999] -ne 73){throw 'CPU remount mismatch'}
} finally {if($child -and !$child.HasExited){Stop-Fixture}}
