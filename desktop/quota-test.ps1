param([Parameter(Mandatory)]$Bin,[Parameter(Mandatory)]$Root)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\..\scripts\host-path.ps1"
$work=Join-Path $Root ("quota-"+[guid]::NewGuid())
Assert-HostPath $work 128MB
$null=New-Item -ItemType Directory $work
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$psi=[Diagnostics.ProcessStartInfo]::new("$Bin\ZstdDrive.exe")
$psi.UseShellExecute=$false
$psi.WorkingDirectory=$work
$psi.Environment['LOCALAPPDATA']=$psi.Environment['USERPROFILE']=$work
$psi.ArgumentList.Add('--isolated-test')
$proc=[Diagnostics.Process]::Start($psi)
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
    }while($timer.Elapsed.TotalSeconds -lt 12)
    $all.Current.Name|Set-Content "$work\controls.txt"
    throw "Missing $Name in $work"
}
function Invoke-Control($Name){
    $element=Find-Control $Name
    $action=$element.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
    $action.Invoke()
    Start-Sleep -Milliseconds 180
}

function Set-Number([string]$number){
    $field=Find-Control 'Quota value'
    $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($number)
    Start-Sleep -Milliseconds 180
}
function Check-Number([string]$expected){
    $field=Find-Control 'Quota value'
    $value=$field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value
    if($value -ne $expected){throw "expected $expected, found $value"}
}
try{
    Invoke-Control 'New volume'
    Check-Number '2'
    Invoke-Control 'Increase quota'
    Check-Number '3'
    Invoke-Control 'Decrease quota'
    Check-Number '2'
    Set-Number '4000'
    Check-Number '1024'
    Invoke-Control 'Increase quota'
    Check-Number '1024'
    Set-Number '0'
    Check-Number '1'
    Invoke-Control 'Decrease quota'
    Check-Number '1'
    Set-Number '32MB'
    Check-Number '1'
    $slider=Find-Control 'Logical quota' 'ControlType.Slider'
    $range=$slider.GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern)
    if($range.Current.Minimum -ne 1 -or $range.Current.Maximum -ne 1024){throw "Unexpected slider range"}
    $range.SetValue(512)
    Start-Sleep -Milliseconds 250
    Check-Number '512'
    (Find-Control 'Unit GB').GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Expand()
    Start-Sleep -Milliseconds 400
    $item=Find-Control 'TB'
    $item.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
    Start-Sleep -Milliseconds 300
    $null=Find-Control 'Unit TB'
    Set-Number '1'
    $path="$work\private\volume.zdrive"
    $inputPath=Find-Control 'Container path' 'ControlType.Edit'
    $inputPath.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($path)
    Start-Sleep -Milliseconds 150
    Invoke-Control 'Create volume'
    $null=Find-Control 'Mount'
    $volume=& "$Bin\zdrive.exe" inspect $path|ConvertFrom-Json
    if ($volume.quota -ne 1TB){throw "Unexpected quota $($volume.quota)"}
    "Confirmed UI-created 1 TB quota in $work"
} finally {
    if(!$proc.HasExited){$null=$proc.CloseMainWindow(); if(!$proc.WaitForExit(1800)){$null=$proc.CloseMainWindow()}; if(!$proc.WaitForExit(8000)){throw "Isolated UI still active PID $($proc.Id)"}}
}
