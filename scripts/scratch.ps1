param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug")
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
$src="$evidence\workspace"
& "$PSScriptRoot\workspace.ps1" $src
$guard="$evidence\guard.txt"
$run | Set-Content $guard
[IO.Compression.ZipFile]::CreateFromDirectory($src,"$evidence\src.zip")
$oldTarget=$env:CARGO_TARGET_DIR
$target="$Drive\build-$run"
try{
    foreach($i in 1..2){
        Start-Fixture
        $null=Assert-Volume
        $tree="$Drive\unpack-$i"
        [IO.Compression.ZipFile]::ExtractToDirectory("$evidence\src.zip",$tree)
        foreach($name in 'Cargo.toml','src\main.rs','a\src\lib.rs','b\src\lib.rs'){
            if ((Get-FileHash "$src\$name").Hash -ne (Get-FileHash "$tree\$name").Hash){throw 'extraction mismatch'}
        }
        $env:CARGO_TARGET_DIR=$target
        $null=Assert-Volume
        cargo build --jobs 2 --offline --manifest-path "$src\Cargo.toml" 2>&1 | Tee-Object "$evidence\build$i.log"
        if ($LASTEXITCODE) {throw 'compile failed'}
        $program="$target\debug\scratch.exe"
        $local="$evidence\scratch-$i.exe"
        [IO.File]::Copy($program,$local)
        if((Get-FileHash $program).Hash -ne (Get-FileHash $local).Hash -or (& $local) -ne '42'){throw 'staged executable mismatch'}
        "Execution on NTFS only. Direct launch on the session drive is unqualified." | Add-Content "$evidence\build$i.log"
        Assert-Volume | ConvertTo-Json -Compress | Tee-Object -FilePath "$evidence\stats.jsonl" -Append
        cargo clean --offline --manifest-path "$src\Cargo.toml" 2>&1 | Tee-Object "$evidence\clean$i.log"
        if ($LASTEXITCODE -or (Test-Path "$target\debug\scratch.exe")){throw 'cleanup failed'}
        if ((Get-Content $guard) -ne $run){throw 'guard changed'}
        Stop-Fixture
    }
}finally{
    $env:CARGO_TARGET_DIR=$oldTarget
    if($child -and !$child.HasExited){Stop-Fixture}
}
