# Check the staged tree by default, or pass a ref before publishing.
[CmdletBinding()]
param([string]$Ref)
$ErrorActionPreference='Stop'
Push-Location "$PSScriptRoot\.."
try {
    if($Ref){
        $paths=git ls-tree -r --name-only $Ref
    }else{
        $paths=git ls-files
    }
    if($LASTEXITCODE -or !$paths){throw 'Unable to enumerate source tree'}
    $ignored=git check-ignore --no-index -- @paths
    if($LASTEXITCODE -gt 1 -or $ignored){throw "Ignored files in source tree. $ignored"}
    $samples=@(
        'target/run.txt','desktop/target/output','artifacts/kit','installer/dist/setup',
        'build/worker','bin/tool.exe','worker.dll','test.pdb','setup.msi','file.zip',
        'debug.log','scratch.tmp','cache/index','temp/data','.cache/abc','tmp/example',
        'foo.zdrive','fixtures/example.zdrive','foo.zdrive-wal','data.bin','.env','cert.pfx',
        'winfsp-x64.sys','winfsp.cat','test.cer'
    )
    $hits=git check-ignore --no-index -- @samples
    if($LASTEXITCODE -or (Compare-Object $hits $samples)){throw 'Check .gitignore against release exclusions'}
    $assets=@(
        'assets/logo.png','assets/screenshots/overview.png','assets/screenshots/folders.png',
        'assets/screenshots/settings.png','assets/screenshots/benchmark.png','assets/screenshots/tray.png',
        'ui-design-system/tray/ZstdDrive-tray.ico','ui-design-system/tray/ZstdDrive-tray.png',
        'ui-design-system/fonts/Geist/Geist.ttf',
        'ui-design-system/fonts/JetBrainsMono/JetBrainsMonoNerdFontMono-Regular.ttf'
    )
    $tree=if($Ref){$Ref}else{git write-tree}
    if(!$tree){throw 'No source tree'}
    $binary=git diff-tree --root --no-commit-id -r --numstat 4b825dc642cb6eb9a060e54bf8d69288fbee4904 $tree
    if($LASTEXITCODE){throw 'Unable to inspect binary content'}
    foreach($line in $binary){
        if($line -match '^-\s+-\s+(.+)$' -and $Matches[1] -notin $assets){throw "Unexpected binary $line"}
    }
    "Checked $($paths.Count) source files and $($samples.Count) ignore rules."
}finally{
    Pop-Location
}
