param([Parameter(Mandatory)][string]$Destination,[Parameter(Mandatory)][string]$Root)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\..\scripts\host-path.ps1"
$dest=(Resolve-Path -LiteralPath $Destination).Path
$work=Join-Path (Resolve-Path -LiteralPath $Root).Path ("desktop-"+[guid]::NewGuid())
Assert-HostPath $work 32MB
$null=New-Item -ItemType Directory $work
foreach($file in 'ZstdDrive.exe','zdrive.exe','zd-windows.exe','recovery\zdrive.exe','DESKTOP.md','desktop-notices\dependencies.txt','desktop-notices\Geist-OFL.txt','desktop-notices\JetBrainsMono-OFL.txt','desktop-notices\Nerd-Fonts-LICENSE.txt'){
    if(!(Test-Path -LiteralPath "$dest\$file" -PathType Leaf)){throw "Missing desktop component $file"}
}
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$psi=[Diagnostics.ProcessStartInfo]::new("$dest\ZstdDrive.exe")
$psi.UseShellExecute=$false
$psi.WorkingDirectory=$work
$psi.Environment['LOCALAPPDATA']=$work
$psi.Environment['USERPROFILE']=$work
$psi.ArgumentList.Add('--isolated-test')
$proc=[Diagnostics.Process]::Start($psi)
try {
    $timeout=[Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 200
        $proc.Refresh()
        if($proc.HasExited){throw "Desktop exited before startup. Check for an existing controller."}
        if($timeout.Elapsed.TotalSeconds -gt 20){throw 'Timed out waiting for the desktop'}
    } until ($proc.MainWindowHandle -and (Test-Path -LiteralPath "$work\50LAB ZDrive"))
    do {
        $proc.Refresh()
        if($proc.HasExited){throw 'Desktop closed before welcome controls appeared'}
        $window=[System.Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
        if($window.Current.ProcessId -ne $proc.Id){throw 'Unexpected window owner'}
        $elements=$window.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition)
        $names=$elements.Current.Name
        if($timeout.Elapsed.TotalSeconds -gt 20){throw "Desktop welcome controls unavailable. Found $($names -join ', ')"}
        Start-Sleep -Milliseconds 150
    } until ($names -contains 'Open container…' -and $names -contains 'New volume…')
    $another=[Diagnostics.Process]::Start($psi)
    if(!$another.WaitForExit(5000) -or $another.ExitCode -ne 0){throw 'Single-instance activation failed'}
    $proc.Refresh()
    if($proc.HasExited){throw 'Original controller lost'}
} finally {
    if(!$proc.HasExited -and (!$proc.CloseMainWindow() -or !$proc.WaitForExit(8000))){throw 'Could not close packaged desktop normally'}
}
if($proc.ExitCode -ne 0){throw "Desktop failed with exit code $($proc.ExitCode)"}
if(Get-ChildItem -LiteralPath "$work\50LAB ZDrive" -File){throw 'Idle desktop persisted unexpected state'}
if(!(Test-Path -LiteralPath "$work\.zdrive\config.toml")){throw 'Missing isolated TOML configuration'}
"Desktop smoke passed in $work"
