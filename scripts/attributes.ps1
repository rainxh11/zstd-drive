param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug")
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
$control="$evidence\control.dat"
$index=[IO.FileAttributes]::NotContentIndexed
$archive=[IO.FileAttributes]::Archive
[IO.File]::WriteAllText($control,$run)
function Test-Index([string]$name,[bool]$wanted){
    $null=Assert-Volume
    $actual=[IO.File]::GetAttributes("$Drive\$name")
    if ([bool]($actual -band $index) -ne $wanted){throw "indexing attribute mismatch on $name"}
    if ([IO.File]::ReadAllText("$Drive\$name") -cne $run){throw "copy mismatch on $name"}
}
try{
    Start-Fixture
    [IO.File]::SetAttributes($control,$archive)
    [IO.File]::Copy($control,"$Drive\plain")
    Test-Index plain $false
    [IO.File]::SetAttributes($control,($archive -bor $index))
    [IO.File]::Copy($control,"$Drive\excluded")
    Test-Index excluded $true
    [IO.File]::SetAttributes("$Drive\plain",($archive -bor $index))
    [IO.File]::SetAttributes("$Drive\excluded",$archive)
    Test-Index plain $true
    Test-Index excluded $false
    Stop-Fixture
    Start-Fixture
    Test-Index plain $true
    Test-Index excluded $false
    # NTFS applies the destination's indexing policy on CopyFile. Compare an
    # identical NTFS source and destination before evaluating a mounted source.
    [IO.File]::Copy($control,"$evidence\ntfs-copy.dat")
    [IO.File]::Copy("$Drive\plain","$evidence\roundtrip.dat")
    if ([IO.File]::GetAttributes("$evidence\roundtrip.dat") -ne [IO.File]::GetAttributes("$evidence\ntfs-copy.dat") -or
        (Get-FileHash "$evidence\roundtrip.dat").Hash -ne (Get-FileHash "$evidence\ntfs-copy.dat").Hash){throw 'round-trip differs from NTFS'}
    Stop-Fixture
}finally{if($child -and !$child.HasExited){Stop-Fixture}}
