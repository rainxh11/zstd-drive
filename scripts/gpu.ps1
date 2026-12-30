param([Parameter(Mandatory)]$Bin,[Parameter(Mandatory)]$Base,[switch]$Compute,[switch]$DirectStorage)
. "$PSScriptRoot\dev.ps1"
$src=(Resolve-Path "$PSScriptRoot\..\gpu\worker.cpp").Path
$dir=(New-Item -ItemType Directory -Path "$Bin\gpu" -Force).FullName
Push-Location $Base
try{
if($DirectStorage){
    $hash="0838E7F71B14ACFBD1AC7ECC5E943F6C95E4F4E679E8A67F8FF6E7C102414321"
    if(!(Test-Path dstorage.nupkg)){
        Invoke-WebRequest https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.directstorage/1.4.0/microsoft.direct3d.directstorage.1.4.0.nupkg -OutFile dstorage.nupkg
    }
    if((Get-FileHash dstorage.nupkg).Hash -ne $hash){throw "DirectStorage package hash"}
    if(!(Test-Path ds)){[IO.Compression.ZipFile]::ExtractToDirectory("$Base\dstorage.nupkg","$Base\ds")}
    cl /nologo /EHsc /O2 /MT /std:c++20 /Ids\native\include $src /Fe:"$dir\directstorage.exe" ds\native\lib\x64\dstorage.lib dxgi.lib d3d12.lib
    if($LASTEXITCODE){throw 'DirectStorage worker build'}
    Copy-Item ds\native\bin\x64\*.dll,ds\LICENSE.txt,ds\NOTICES.txt $dir
}
if($Compute){
    $pin="1a68f632f0c88cb69d393b02343d0f5bddc932a7"
    if(!(Test-Path DirectStorage)){
        git clone https://github.com/microsoft/DirectStorage.git DirectStorage
        git -C DirectStorage checkout --detach $pin
    }
    if((git -C DirectStorage rev-parse HEAD) -ne $pin){throw 'Reference shader revision'}
    Set-Location "$Base/DirectStorage/zstd"
    $packages=@{
        'Microsoft.Direct3D.DXC/1.8.2505.32'='C6E82B70C14552F1DD58E4A79C93EEAB1567EEB0A9EE63A51564C410429BCE3E'
        'WinPixEventRuntime/1.0.240308001'='726ACC93D6968E2146261A1E415521747D50AD69894C2B42B5D0D4C29FD66EC4'
        'Microsoft.Direct3D.DirectStorage/1.3.0'='8AB6C1082537565388B79050D94FDD7F5F437CD0F1D909E7B19F786042B97177'
    }
    foreach($spec in $packages.Keys){
        $id=$spec.Replace('/','.')
        if(!(Test-Path "$Base/$id.zip")){
            Invoke-WebRequest "https://api.nuget.org/v3-flatcontainer/$($spec.ToLower())/$($id.ToLower()).nupkg" -OutFile "$Base/$id.zip"
        }
        if((Get-FileHash "$Base/$id.zip").Hash -ne $packages[$spec]){throw "Bad package $id"}
        if(!(Test-Path "packages/$id")){
            [IO.Compression.ZipFile]::ExtractToDirectory("$Base/$id.zip","$Base/DirectStorage/zstd/packages/$id")
        }
    }
    msbuild zstd.sln /t:zstdgpu_demo /p:Configuration=Release /p:Platform=x64 /m:3 /v:q *> "$base/shader.log"
    if($LASTEXITCODE){throw "Reference build failed, see $base\shader.log"}
    cl /nologo /EHsc /O2 /MD /DNDEBUG /DCOMPUTE /std:c++20 /Izstdgpu /IThirdParty /IThirdParty\zstd_educational_decoder /Izstdgpu_tests /Ix64\Release\Shaders $src zstdgpu_tests\libzstdgpu.cpp /Fe:"$dir\compute.exe" x64\Release\zstdgpu.lib dxgi.lib d3d12.lib windowsapp.lib
    if($LASTEXITCODE){throw 'Compute worker build'}
    Copy-Item ..\LICENSE* "$dir\shader-license.txt"
}
}finally{Pop-Location}
