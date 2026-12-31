# Run only in the isolated test guest from a fresh, administrator-controlled directory.
[CmdletBinding()]
param([Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$ExpectedHash)
$ErrorActionPreference='Stop'
if($env:COMPUTERNAME -ne 'ZDRIVE-LAB' -or (Get-CimInstance Win32_ComputerSystem).Model -ne 'Virtual Machine'){throw 'Guest only'}
if((Confirm-SecureBootUEFI) -or "$(bcdedit.exe /enum '{current}')" -notmatch 'testsigning\s+Yes'){throw 'Guest not configured for test signing'}
$sys="$PSScriptRoot\ZdFilter.sys"
$reg='HKLM:\SYSTEM\CurrentControlSet\Services\ZdFilter'
if((Get-FileHash $sys).Hash -ne $ExpectedHash -or (Test-Path $reg) -or (Test-Path "$PSScriptRoot\lab.cer")){throw 'Unexpected driver hash or previous installation'}
$created=$false
$loaded=$false
$cert=$null
try {
    $cert=New-SelfSignedCertificate -Type CodeSigningCert -Subject "CN=ZdFilter lab $([guid]::NewGuid())" -CertStoreLocation Cert:\LocalMachine\My -KeyExportPolicy NonExportable
    $null=Export-Certificate -Cert $cert -FilePath "$PSScriptRoot\lab.cer"
    $null=Import-Certificate -FilePath "$PSScriptRoot\lab.cer" -CertStoreLocation Cert:\LocalMachine\Root
    & "$PSScriptRoot\signtool.exe" sign /sm /s My /sha1 $cert.Thumbprint /fd SHA256 $sys
    if($LASTEXITCODE -or (Get-AuthenticodeSignature $sys).Status -ne 'Valid'){throw 'Test signing failed'}
    Write-Output "Guest-signed SHA256 $((Get-FileHash $sys).Hash)"
    & sc.exe create ZdFilter type= filesys start= demand error= normal binPath= $sys depend= FltMgr group= 'FSFilter Compression'
    if($LASTEXITCODE){throw 'Service creation failed'}
    $created=$true
    $key="$reg\Parameters\Instances"
    $null=New-Item "$key\ZdFilter Instance" -Force
    Set-ItemProperty $key DefaultInstance 'ZdFilter Instance'
    Set-ItemProperty "$key\ZdFilter Instance" Altitude '165731'
    $null=New-ItemProperty "$key\ZdFilter Instance" Flags -PropertyType DWord -Value 1
    & fltmc.exe load ZdFilter
    if($LASTEXITCODE){throw 'Filter load failed'}
    $loaded=$true
} finally {
    if($created -and !$loaded){sc.exe delete ZdFilter}
    if($cert){
        $root="Cert:\LocalMachine\Root\$($cert.Thumbprint)"
        if(Test-Path $root){Remove-Item -LiteralPath $root}
        Remove-Item -LiteralPath "Cert:\LocalMachine\My\$($cert.Thumbprint)" -DeleteKey
        if((Test-Path $root) -or (Test-Path "Cert:\LocalMachine\My\$($cert.Thumbprint)")){throw 'Test certificate cleanup failed'}
    }
}
