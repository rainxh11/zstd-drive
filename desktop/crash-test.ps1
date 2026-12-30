param([Parameter(Mandatory)]$Bin,[Parameter(Mandatory)]$Root,[Parameter(Mandatory)][ValidatePattern('^[A-SU-Y]:$')]$Drive)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\..\scripts\host-path.ps1"
$work=Join-Path $Root ("crash-"+[guid]::NewGuid())
Assert-HostPath $work 128MB
$null=New-Item -ItemType Directory $work
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
if (Test-Path "$Drive\") {throw 'Occupied drive'}
$null=New-Item -ItemType Directory "$work\.zdrive","$work\bin"
Copy-Item -LiteralPath "$Bin\ZstdDrive.exe","$Bin\zdrive.exe","$Bin\zd-windows.exe" -Destination "$work\bin"
$Bin="$work\bin"
$psi=[Diagnostics.ProcessStartInfo]::new("$Bin\ZstdDrive.exe")
$psi.UseShellExecute=$false
$psi.WorkingDirectory=$work
$psi.Environment['LOCALAPPDATA']=$psi.Environment['USERPROFILE']=$work
$psi.ArgumentList.Add('--isolated-test')
. "$PSScriptRoot\exit-test-app.ps1"
function Find-Control($Name,$type){
    $timer=[Diagnostics.Stopwatch]::StartNew()
    do{
        Start-Sleep -Milliseconds 150
        $proc.Refresh()
        if($proc.HasExited){throw "Test app exited unexpectedly"}
        if($proc.MainWindowHandle -eq [IntPtr]::Zero){continue}
        $window=[System.Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
        if($window.Current.ProcessId -ne $proc.Id){throw "Wrong process"}
        $all=$window.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition)
        foreach($item in $all){if($item.Current.Name -like $Name -and (!$type -or $item.Current.ControlType.ProgrammaticName -eq $type)){return $item}}
    }while($timer.Elapsed.TotalSeconds -lt 28)
    $all.Current.Name|Set-Content "$work\controls.txt"
    throw "Missing $Name in $work"
}
function Invoke-Control($Name){
    $element=Find-Control $Name
    $action=$element.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
    $action.Invoke()
    Start-Sleep -Milliseconds 180
}

$cli="$Bin\zdrive.exe"
$hostExe="$Bin\zd-windows.exe"
$path="$work\private\Alpha.zdrive"
$other="$work\private\Beta.zdrive"
$volume=& $cli create $path --quota 1024GiB | ConvertFrom-Json
if ($LASTEXITCODE){throw 'Failed to create volume'}
$second=& $cli create $other --quota 2GiB | ConvertFrom-Json
if ($LASTEXITCODE){throw 'Failed to create second volume'}
@"
start_with_windows = false
compression_threads = 4
[thread_overrides]
"$($volume.uuid)" = 6
[[auto_mount]]
path = '$path'
uuid = '$($volume.uuid)'
drive = '$Drive'
[[volumes]]
path = '$other'
uuid = '$($second.uuid)'
"@ | Set-Content -LiteralPath "$work\.zdrive\config.toml"
function Get-TestHost {
    $stats=& $cli stats $Drive --json | ConvertFrom-Json
    if ($LASTEXITCODE -or $stats.uuid -ne $volume.uuid -or $stats.compression_threads -ne 6) {throw 'Wrong test volume or override'}
    $child=Get-Process -Id $stats.pid
    if ($child.Path -ne $hostExe) {throw 'Unexpected executable'}
    return $child
}
"Testing in $work"
$proc=[Diagnostics.Process]::Start($psi)
try {
    $null=Find-Control "Alpha · $Drive · 1 TB"
    $first=Get-TestHost
    Invoke-Control 'Beta · Offline · 2 GB'
    $null=Find-Control 'Delete volume…'
    Invoke-Control "Alpha · $Drive · 1 TB"
    $null=Find-Control 'Unmount…'
    $data=[byte[]]::new(4MB)
    [Random]::new(5).NextBytes($data)
    $file="$Drive\payload.bin"
    [IO.File]::WriteAllBytes($file,$data)
    $expected=(Get-FileHash -LiteralPath $file).Hash
    # Terminate only this disposable process, confirmed by UUID and package path.
    $first.Kill()
    if (!$first.WaitForExit(5000)) {throw 'Test host did not exit'}
    Start-Sleep -Milliseconds 550
    $null=Find-Control "Alpha · $Drive · 1 TB"
    $next=Get-TestHost
    if ($next.Id -eq $first.Id -or (Get-FileHash -LiteralPath $file).Hash -ne $expected) {throw 'Crash recovery failed'}
    "Recovered $($first.Id) to $($next.Id) and verified payload"
    & $cli unmount $Drive --uuid $volume.uuid
    if ($LASTEXITCODE) {throw 'Clean unmount failed'}
    $null=Find-Control 'Alpha · Offline · 1 TB'
    Exit-TestDesktop $proc
} finally {
    if (!$proc.HasExited) {Write-Warning "Inspect disposable test desktop $($proc.Id) in $work"}
}
'fn main() { println!("fixture stdout"); eprintln!("fixture stderr"); std::process::exit(19); }' | Set-Content -LiteralPath "$work\fail.rs"
rustc "$work\fail.rs" -o $hostExe
if ($LASTEXITCODE) {throw 'Could not build crash fixture'}
$proc=[Diagnostics.Process]::Start($psi)
try {
    $null=Find-Control 'Alpha · Retrying · 1 TB'
    Invoke-Control 'Close'
    $null=Find-Control 'zd-windows.exe failed'
    $null=Find-Control '*fixture stdout*'
    $null=Find-Control '*fixture stderr*'
    $dir="$work\50LAB ZDrive\managed-$($volume.uuid)"
    $runs=Get-ChildItem -LiteralPath $dir -Filter '*.stdout.log' | Where-Object {Select-String -LiteralPath $_.FullName -Pattern 'fixture stdout' -Quiet}
    if ($runs.Count -ne 6) {throw "Expected six host attempts, got $($runs.Count)"}
    Invoke-Control 'OK'
    if (!$proc.WaitForExit(6000)) {throw 'OK did not exit'}
    "Five retries, hidden window restore, stdout, stderr and OK passed in $work"
} finally {
    if (!$proc.HasExited) {Write-Warning "Inspect disposable test desktop $($proc.Id) in $work"}
}
