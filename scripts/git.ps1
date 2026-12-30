param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug")
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
function Invoke-TestGit {
    $out = git -c core.autocrlf=false -c core.fsmonitor=false -c gc.auto=0 @args
    if ($LASTEXITCODE){throw "git failed $args"}
    $out
}
$repo="$evidence\repo"
Invoke-TestGit init -q -b main $repo
1..25|ForEach-Object {"row $_"|Set-Content "$repo\f$_.txt"}
Invoke-TestGit -C $repo add .
Invoke-TestGit -C $repo -c user.name=zd-test -c user.email=zd@example.invalid -c commit.gpgsign=false commit -qm seed
try{
    Start-Fixture
    $dst="$Drive\checkout"
    Invoke-TestGit clone --no-local -q $repo $dst
    if(Invoke-TestGit -C $dst status --porcelain){throw 'untracked changes'}
    'modified'|Set-Content "$dst\f1.txt"
    Invoke-TestGit -C $dst restore f1.txt
    Assert-Volume|ConvertTo-Json -Compress
    Stop-Fixture
    Start-Fixture
    if(Invoke-TestGit -C $dst status --porcelain){throw 'changed after remount'}
    foreach($i in 1..25){if ((Get-FileHash "$dst\f$i.txt").Hash -ne (Get-FileHash "$repo\f$i.txt").Hash){throw "file $i mismatch"}}
    Assert-Volume|ConvertTo-Json -Compress
    Stop-Fixture
}finally{if($child -and !$child.HasExited){Stop-Fixture}}

