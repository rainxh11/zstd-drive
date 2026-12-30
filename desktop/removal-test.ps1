param([Parameter(Mandatory)]$Bin,[Parameter(Mandatory)]$Root)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\..\scripts\host-path.ps1"
$work=Join-Path $Root ("removal-"+[guid]::NewGuid())
Assert-HostPath $work 128MB
$null=New-Item -ItemType Directory $work
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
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

$path="$work\private\Example.zdrive"
$volume=& "$Bin\zdrive.exe" create $path --quota 2GiB |ConvertFrom-Json
if($LASTEXITCODE){throw 'Creation failed'}
$hash=(Get-FileHash -LiteralPath $path).Hash
$null=New-Item -ItemType Directory "$work\.zdrive"
$config="$work\.zdrive\config.toml"
function Save-TestVolume([bool]$missing,[bool]$autoMount){
    $file=if($missing){"$work\unavailable\Example.zdrive"}else{$path}
    $settings=@"
start_with_windows = false
[gpu_overrides]
"$($volume.uuid)" = true
[[shrink]]
path = '$file'
uuid = '$($volume.uuid)'
enabled_at = 1
after_unmount = true
"@
    if ($autoMount) {
        $settings+=[Environment]::NewLine + @"
[[auto_mount]]
path = '$file'
uuid = '$($volume.uuid)'
drive = 'Y:'
"@
    }
    Set-Content -LiteralPath $config -Value $settings
}
function Assert-Absent([string[]]$names){
    $window=[System.Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
    $all=$window.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition)
    foreach($item in $all){if($names -contains $item.Current.Name){throw "Unexpected $($item.Current.Name)"}}
}
foreach($case in 'missing-auto','missing-scheduled','missing-session','keep','replace','delete'){
    $missing=$case -like 'missing-*'
    Save-TestVolume $missing ($case -eq 'missing-auto')
    if ($case -eq 'missing-session') {
        $letter=90..68 | ForEach-Object { "$([char]$_):" } | Where-Object { !(Test-Path "$_\") } | Select-Object -First 1
        if(!$letter){throw 'No free letter for the interrupted session test'}
        $dir="$work\50LAB ZDrive\managed-$($volume.uuid)"
        $record="$dir\session-$([Diagnostics.Process]::GetCurrentProcess().SessionId).json"
        $previous=Start-Process -FilePath "$Bin\zdrive.exe" -ArgumentList '--version' -PassThru -Wait -WindowStyle Hidden
        $data=@{
            schema=1; uuid=$volume.uuid; path="$work\unavailable\Example.zdrive"
            drive=$letter; mount_id=[guid]::NewGuid().ToString(); exe="$Bin\zd-windows.exe"
            process=@($previous.Id,$previous.StartTime.ToFileTimeUtc())
        }
        $data|ConvertTo-Json|Set-Content -LiteralPath $record
        $original=(Get-FileHash -LiteralPath $record).Hash
        'start_with_windows = false'|Set-Content -LiteralPath $config
    }
    $proc=[Diagnostics.Process]::Start($psi)
    try {
        if($missing){
            $null=Find-Control 'Missing'
            Assert-Absent @('Mount','Shrink…','Delete volume…','Check volume…')
            Invoke-Control 'Remove from list…'
            $null=Find-Control 'Remove missing volume?'
            Assert-Absent @('Delete permanently')
            Invoke-Control 'Remove from list'
        }else{
            Invoke-Control 'Delete volume…'
            $null=Find-Control 'Delete permanently'
            Invoke-Control 'Cancel'
            if((Get-FileHash $path).Hash -ne $hash){throw 'Cancel changed the file'}
            Invoke-Control 'Delete volume…'
            if($case -eq 'replace'){
                [IO.File]::Move($path,"$path.saved")
                $other=& "$Bin\zdrive.exe" create $path --quota 3GiB |ConvertFrom-Json
                if($LASTEXITCODE){throw 'Replacement creation failed'}
                Invoke-Control 'Delete permanently'
                $null=Find-Control '*Volume changed*'
                $found=& "$Bin\zdrive.exe" inspect $path |ConvertFrom-Json
                if($found.uuid -ne $other.uuid -or !(Select-String -Quiet -LiteralPath $config -Pattern $volume.uuid)){throw 'Replacement was not protected'}
                [IO.File]::Move($path,"$path.replaced")
                [IO.File]::Move("$path.saved",$path)
                "Passed changed UUID refusal"
                continue
            }
            if($case -eq 'keep'){Invoke-Control 'Remove from list'}else{Invoke-Control 'Delete permanently'}
        }
        $null=Find-Control 'Open container…'
    }finally{
        Exit-TestDesktop $proc
    }
    if(Select-String -Quiet -LiteralPath $config -Pattern $volume.uuid){throw "Stale settings in $config"}
    if($case -eq 'missing-session'){
        $saved=Get-ChildItem -LiteralPath $dir -Filter 'unresolved-*.json'
        if((Test-Path $record) -or !$saved -or (Get-FileHash $saved.FullName).Hash -ne $original){throw 'Expected an intact archived record'}
    }
    if($case -eq 'delete'){
        if(Test-Path -LiteralPath $path){throw 'File was not deleted'}
    }elseif((Get-FileHash $path).Hash -ne $hash){throw 'File changed'}
    "Passed $case"
}
"Removal checks passed in $work"
