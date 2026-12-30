param($Bin="$PSScriptRoot\..\target\release",$Out="$PSScriptRoot\..\artifacts",[string]$Gui,[switch]$Gpu,[string]$Version)
$ErrorActionPreference='Stop'
$Bin=(Resolve-Path $Bin).Path
if ((Split-Path $Bin -Leaf) -ne 'release'){throw 'Use a release build'}
if($Version){
    if($Version -notmatch '^\d+\.\d+\.\d+$'){throw 'Expected a release version'}
    $dst=Join-Path $Out "ZstdDrive-$Version-portable"
}else{
    $id=(git rev-parse --short HEAD)
    if ($LASTEXITCODE -or !$id){throw 'Cannot identify build'}
    $dst=Join-Path $Out "zdrive-$id-x64"
}
$null=New-Item -ItemType Directory $dst
$null=New-Item -ItemType Directory "$dst\recovery"
$files=@("zdrive.exe","zd-windows.exe","zd-driver.exe")
foreach ($file in $files){[IO.File]::Copy("$Bin\$file","$dst\$file")}
$kit=$env:ZDRIVE_DRIVER_KIT
if(!$kit){throw 'Build with ZDRIVE_DRIVER_KIT pointing at the signed driver kit.'}
$null=New-Item -ItemType Directory "$dst\driver"
foreach($file in 'winfsp-x64.dll','winfsp.sxs','driver.sha256','zstddrive.sys'){
    [IO.File]::Copy("$kit\$file","$dst\driver\$file")
}
$driverHash=(Get-FileHash "$dst\driver\zstddrive.sys").Hash
if($driverHash -cne [IO.File]::ReadAllText("$dst\driver\driver.sha256") -or
    [IO.File]::ReadAllText("$dst\driver\winfsp.sxs") -cne "0ZDrive"+$driverHash.Substring(0,16)){throw 'Inconsistent driver kit'}
& "$dst\zd-driver.exe" verify
if($LASTEXITCODE){throw 'The maintenance helper does not match this driver kit'}
[IO.File]::Copy("$PSScriptRoot\..\winfsp\rust\License.txt","$dst\driver\License.txt")
[IO.File]::Copy("$PSScriptRoot\..\winfsp\LGPL-3.0.txt","$dst\driver\LGPL-3.0.txt")
[IO.File]::Copy("$PSScriptRoot\..\LICENSE","$dst\LICENSE")
$deps=cargo metadata --locked --format-version 1 --all-features --filter-platform x86_64-pc-windows-msvc --manifest-path "$PSScriptRoot\..\Cargo.toml" | ConvertFrom-Json -Depth 80
if($LASTEXITCODE){throw 'Cannot read application dependency notices'}
$notices=[Text.StringBuilder]::new()
foreach($pkg in ($deps.packages | Where-Object source | Sort-Object name,version)){
    $null=$notices.AppendLine("===== $($pkg.name) $($pkg.version) =====").AppendLine([string]$pkg.license).AppendLine([string]$pkg.repository)
    foreach($doc in (Get-ChildItem -LiteralPath (Split-Path $pkg.manifest_path) -File | Where-Object Name -Match '^(licen[sc]e|notice|copying|copyright)([.-].*)?$')){
        $null=$notices.AppendLine([IO.File]::ReadAllText($doc.FullName))
    }
}
[IO.File]::WriteAllText("$dst\dependencies.txt",$notices.ToString())
[IO.File]::Copy("$Bin\zdrive.exe","$dst\recovery\zdrive.exe")
[IO.File]::Copy("$PSScriptRoot\restore-docker-desktop.ps1","$dst\recovery\restore-docker-desktop.ps1")
if($Gpu){
    $null=New-Item -ItemType Directory "$dst\gpu"
    foreach($file in 'directstorage.exe','dstorage.dll','dstoragecore.dll','LICENSE.txt','NOTICES.txt'){
        [IO.File]::Copy("$Bin\gpu\$file","$dst\gpu\$file")
    }
    if(Test-Path "$Bin\gpu\compute.exe"){
        foreach($file in 'compute.exe','shader-license.txt'){[IO.File]::Copy("$Bin\gpu\$file","$dst\gpu\$file")}
    }
}
foreach($file in 'BUILD.md','GPU.md','README.md','RESULTS.md','RELEASE.md','STORAGE.md','Cargo.lock'){
    [IO.File]::Copy("$PSScriptRoot\..\$file","$dst\$file")
}
$null=New-Item -ItemType Directory "$dst\results"
foreach($file in 'gpu-drives.csv','gpu-engines.csv','gpu-qualification.json','sparse.csv','capacity-v2.csv','summary-v2.csv','trials-v2.csv','build-v2.csv','upstream-v2.txt'){
    [IO.File]::Copy("$PSScriptRoot\..\results\$file","$dst\results\$file")
}
& "$dst\recovery\zdrive.exe" features | Set-Content "$dst\features.json"
if ($LASTEXITCODE){throw "offline CLI missing"}
$features=Get-Content "$dst\features.json" -Raw | ConvertFrom-Json
if ($features.format -ne 2 -or $features.container -ne 'zdrive-sparse'){throw 'Expected v2 sparse storage'}
if($Gui){
    & "$PSScriptRoot\..\desktop\package.ps1" -Destination (Resolve-Path $dst).Path -Gui (Resolve-Path $Gui).Path | Out-Host
    if(!(Test-Path -LiteralPath "$dst\ZstdDrive.exe" -PathType Leaf)){throw 'Desktop stage incomplete'}
}
if($Gui){
    $null=New-Item -ItemType Directory "$dst\assets\screenshots"
    [IO.File]::Copy("$PSScriptRoot\..\assets\logo.png","$dst\assets\logo.png")
    foreach($shot in 'mounted','settings','create','setup','schedule'){
        [IO.File]::Copy("$PSScriptRoot\..\assets\screenshots\$shot.png","$dst\assets\screenshots\$shot.png")
    }
}
$hashes=Get-ChildItem -File -Recurse $dst | ForEach-Object {
    [pscustomobject]@{path=[IO.Path]::GetRelativePath($dst,$_.FullName);sha256=(Get-FileHash $_.FullName).Hash}
}
$hashes | ConvertTo-Json | Set-Content "$dst\manifest.json"
if(Test-Path "$dst.zip"){throw "Archive already exists"}
[IO.Compression.ZipFile]::CreateFromDirectory($dst,"$dst.zip")
(Resolve-Path "$dst.zip").Path
