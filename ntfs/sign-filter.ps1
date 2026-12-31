# Windows PowerShell. Sign a copy without installing trust or loading a driver.
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
$kits=Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits\10\bin'
$tool=Get-ChildItem -Path "$kits\*\x64\signtool.exe" | Sort-Object FullName | Select-Object -Last 1
if(!$tool){throw 'Install Windows SDK signing tools on the build machine.'}
$dir="$PSScriptRoot\filter\target\release"
$temp="$dir\ZdFilter-$([guid]::NewGuid()).sys"
$cert=$null
try{
    Copy-Item -LiteralPath "$dir\ZdFilter.sys" -Destination $temp
    $cert=New-SelfSignedCertificate -Subject 'CN=ZstdDrive NTFS test driver' -Type CodeSigningCert -CertStoreLocation Cert:\CurrentUser\My -KeyExportPolicy NonExportable -KeyAlgorithm RSA -KeyLength 3072 -HashAlgorithm SHA256 -NotAfter (Get-Date).AddYears(2)
    & $tool.FullName sign /s My /sha1 $cert.Thumbprint /fd SHA256 $temp
    if($LASTEXITCODE){throw 'Driver signing failed'}
    Copy-Item -LiteralPath $temp -Destination "$dir\ZdFilter.signed.sys" -Force
}finally{
    if($cert){Remove-Item -LiteralPath "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey}
    if(Test-Path -LiteralPath $temp){Remove-Item -LiteralPath $temp}
}
