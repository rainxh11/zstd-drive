# Build inputs for the x64 test release. Never installs a certificate or driver.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Out,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ExpectedImageHash,
    [string]$Image="$PSScriptRoot\..\winfsp\rust\kernel\target\image\winfsp-rust-check.sys",
    [string]$Runtime="${env:ProgramFiles(x86)}\WinFsp\bin\winfsp-x64.dll"
)
$ErrorActionPreference='Stop'
if((Get-FileHash -LiteralPath $Image).Hash -ne $ExpectedImageHash){throw 'Unexpected driver build'}
if((Get-FileHash -LiteralPath $Runtime).Hash -ne '91D033A687CFA43504C2A8D399E241929F754856668842DED8815FAD2E3B00D7' -or
    (Get-AuthenticodeSignature -LiteralPath $Runtime).Status -ne 'Valid'){throw 'Expected the signed WinFsp 2.2.26323 x64 user library'}
$sign=(Get-ChildItem -Path "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" |Sort-Object FullName|Select-Object -Last 1).FullName
if(!$sign){throw 'Install Windows SDK signing tools'}
$dir=(New-Item -ItemType Directory -Path $Out).FullName
$sys=Join-Path $dir 'zstddrive.sys'
[IO.File]::Copy((Resolve-Path -LiteralPath $Image).Path,$sys)
[IO.File]::Copy((Resolve-Path -LiteralPath $Runtime).Path,"$dir\winfsp-x64.dll")
$version=(Select-String -Path "$PSScriptRoot\..\Cargo.toml" -Pattern '^version = "([0-9.]+)"$').Matches[0].Groups[1].Value
$cert=New-SelfSignedCertificate -Subject "CN=ZstdDrive $version test driver" -CertStoreLocation Cert:\CurrentUser\My -Type CodeSigningCert -KeyExportPolicy NonExportable -KeyAlgorithm RSA -KeyLength 3072 -HashAlgorithm SHA256 -NotAfter (Get-Date).AddYears(2)
try {
    & $sign sign /s My /sha1 $cert.Thumbprint /fd sha256 $sys
    if($LASTEXITCODE){throw 'Driver test signing failed'}
    $signature=Get-AuthenticodeSignature -LiteralPath $sys
    if($signature.SignerCertificate.Thumbprint -ne $cert.Thumbprint -or $signature.Status -notin 'Valid','UnknownError','NotTrusted'){throw "Unexpected signature $($signature.Status)"}
    $sha=(Get-FileHash -LiteralPath $sys).Hash
    [IO.File]::WriteAllText("$dir\winfsp.sxs","0ZDrive"+$sha.Substring(0,16))
    [IO.File]::WriteAllText("$dir\driver.sha256",$sha)
    "Driver SHA256 $sha"
} finally {
    Remove-Item -LiteralPath "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey
}
