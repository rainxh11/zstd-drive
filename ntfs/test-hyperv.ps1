# Elevated Windows PowerShell 5.1 on the Hyper-V host. No host signing or driver installation.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][pscredential]$Credential,
    [string]$VMName='ZDrive-Tiny11',
    [string]$Kit='C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64'
)
$ErrorActionPreference='Stop'
$vm=Get-VM -Name $VMName
if($vm.State -ne 'Running' -or (Get-VMFirmware -VM $vm).SecureBoot -ne 'Off'){throw 'Expected a running, test-configured Hyper-V guest'}
$run='NTFS-'+[guid]::NewGuid()
$local=(New-Item -ItemType Directory -Path "$PSScriptRoot\target\$run").FullName
$dest="C:\ZDriveLab\$run"
Write-Output "Guest evidence $local"
$sys="$PSScriptRoot\filter\target\release\ZdFilter.sys"
$app="$PSScriptRoot\target\release\ZstdDrive.exe"
$s=New-PSSession -VMId $vm.Id -Credential $Credential
try{
    $before=Invoke-Command -Session $s {
        param($p)
        if($env:COMPUTERNAME -ne 'ZDRIVE-LAB' -or (Get-CimInstance Win32_ComputerSystem).Model -ne 'Virtual Machine'){throw 'Guest mismatch'}
        $null=New-Item -ItemType Directory $p
        (Get-CimInstance Win32_OperatingSystem).LastBootUpTime
    } -ArgumentList $dest
    foreach($file in @($sys,$app,"$PSScriptRoot\guest-test.ps1","$PSScriptRoot\guest-cache.ps1","$PSScriptRoot\guest-driver.ps1","$Kit\signtool.exe","$Kit\mssign32.dll","$env:WINDIR\System32\vcruntime140.dll")){
        Copy-Item -LiteralPath $file -Destination $dest -ToSession $s
    }
    Invoke-Command -Session $s {
        param($p,$h,$exeHash)
        Set-ExecutionPolicy Bypass -Scope Process -Force
        if((Get-FileHash "$p\ZstdDrive.exe").Hash -ne $exeHash){throw 'Guest executable mismatch'}
        "ZstdDrive.exe SHA256 $exeHash"
        & "$p\guest-test.ps1" -ExpectedHash $h
    } -ArgumentList $dest,(Get-FileHash $sys).Hash,(Get-FileHash $app).Hash | Out-File "$local\run.txt" -Width 400 -Encoding utf8
    Invoke-Command -Session $s {
        param($boot)
        if((Get-CimInstance Win32_OperatingSystem).LastBootUpTime -ne $boot){throw 'Unexpected reboot'}
        if(Test-Path HKLM:\SYSTEM\CurrentControlSet\Services\ZdFilter){throw 'Test service still installed'}
        "Same boot verified. SecureBoot=$(Confirm-SecureBootUEFI)"
        bcdedit.exe /enum '{current}' | Select-String testsigning | ForEach-Object Line
    } -ArgumentList $before | Out-File "$local\run.txt" -Append -Encoding utf8
    if(!(Select-String -Path "$local\run.txt" -Pattern 'WORKLOAD PASSED' -Quiet)){throw 'Missing completion marker'}
    Get-Content "$local\run.txt"
}finally{
    Copy-Item -Path "$dest\*.log","$dest\*.txt","$dest\*.json" -FromSession $s -Destination $local -ErrorAction Continue
    Remove-PSSession $s
}
