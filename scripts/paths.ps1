param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug")
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
$parent=[IO.Path]::GetDirectoryName($path)
function Assert-Refusal([string]$source,[string]$tag){
    & $cli check $source --full 2> "$evidence\$tag.log"
    if(!$LASTEXITCODE -or (Get-Content "$evidence\$tag.log" -Raw) -notmatch 'linked file refused'){throw "$tag did not reject link"}
}
$original=(Get-FileHash $path).Hash
$copy="$parent\copy.zdrive"
[IO.File]::Copy($path,$copy)
$null=New-Item -ItemType HardLink -Path "$parent\other" -Target $copy
Assert-Refusal $copy 'linked-main'
$dest="$evidence\existing"
$null=New-Item -ItemType Directory $dest
$run|Set-Content "$dest\keep"
& $cli export $path $dest 2> "$evidence\refused-export.log" | Set-Content "$evidence\refused-export.jsonl"
if(!$LASTEXITCODE -or (Get-Content "$dest\keep") -ne $run -or (Get-FileHash $path).Hash -ne $original){throw 'existing export destination'}
Invoke-DriveCli check $path --full
'Recovery paths verified'
