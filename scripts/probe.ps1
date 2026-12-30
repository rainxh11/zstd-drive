param($Bin="$PSScriptRoot\..\target\debug", $Drive="Z:")
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path "$Bin\zd-windows.exe").Path
$start = [Diagnostics.ProcessStartInfo]::new($exe,$Drive)
$start.UseShellExecute=$false
$start.RedirectStandardInput=$true
$start.RedirectStandardOutput=$true
$start.CreateNoWindow=$true
$p=[Diagnostics.Process]::Start($start)
try {
    if ($p.StandardOutput.ReadLineAsync().WaitAsync([timespan]::FromSeconds(12)).GetAwaiter().GetResult() -ne "ready") {throw "probe failed"}
    $file = "$Drive\hello.txt"
    if ((Get-Content -Raw $file) -cne "50LAB ZDrive$([char]13)$([char]10)") { throw "read failed" }
    $digest = (Get-FileHash $file).Hash
    if ((pwsh -NoProfile -Command "(Get-FileHash '$file').Hash") -ne $digest) { throw "second read failed" }
    $shell=New-Object -ComObject Shell.Application
    $item=$shell.NameSpace("$Drive\").ParseName("hello.txt")
    if ($item.Size -ne 14) {throw "Explorer namespace failed"}
    & "$Bin\denial.exe" $file
    if ($LASTEXITCODE) {throw "anonymous access check failed"}
    & $exe $Drive
    if (!$LASTEXITCODE -or (Get-FileHash $file).Hash -ne $digest) {throw "collision failed"}
    "verified $digest"
} finally {
    $p.StandardInput.Close()
    if (!$p.WaitForExit(10000)) {throw "probe teardown timed out"}
}
if ($p.ExitCode -or (Test-Path "$Drive\")) {throw "stale mount or failure"}
"clean teardown"

