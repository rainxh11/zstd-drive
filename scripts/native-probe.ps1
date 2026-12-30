param([Parameter(Mandatory)]$Exe,$Drive='Z:',[switch]$Mountdev)
$ErrorActionPreference='Stop'
if ($Drive -notmatch '^[A-Z]:$' -or (Test-Path "$Drive\")){throw "occupied drive"}
if ((Get-FileHash $Exe).Hash -ne '08C8B8F6C56F9147FE9BE7ED8FE437952DC3E6C5F26A519CFD9395DEFF4ADC30'){throw 'test binary mismatch'}
. "$PSScriptRoot\dev.ps1"
$sdk='C:\Program Files (x86)\WinFsp'
$dir="$sdk\samples\memfs"
$flags=if($Mountdev){@("/DPROBE_MOUNTDEV")}else{@()}
cl @flags /nologo /O2 /EHsc /std:c++17 /DMEMFS_STANDALONE /DUNICODE /D_UNICODE /I "$sdk\inc" /I "$dir" "$dir\memfs.cpp" "$PSScriptRoot\memfs-probe.c" "$sdk\lib\winfsp-x64.lib" advapi32.lib delayimp.lib /Fo:target\ /Fe:target\memfs-probe.exe /link /delayload:winfsp-x64.dll
if ($LASTEXITCODE){throw 'sample build failed'}
$sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$run=[guid]::NewGuid().ToString()
$start=[Diagnostics.ProcessStartInfo]::new((Resolve-Path target\memfs-probe.exe).Path)
$start.UseShellExecute=$false
$start.CreateNoWindow=$true
$start.RedirectStandardInput=$true
$start.RedirectStandardOutput=$true
foreach($arg in @($Drive,("O:$sid"+"G:$sid"+"D:P(A;OICI;FA;;;$sid)"),$run)){$start.ArgumentList.Add($arg)}
$child=[Diagnostics.Process]::Start($start)
try{
    if($child.StandardOutput.ReadLineAsync().WaitAsync([timespan]::FromSeconds(10)).GetAwaiter().GetResult() -ne "$run $($child.Id)"){throw "unexpected sample"}
    $test=[Diagnostics.ProcessStartInfo]::new($Exe,'--external --resilient exec_test')
    $test.UseShellExecute=$false
    $test.WorkingDirectory="$Drive\"
    $test.Environment['PATH']="$sdk\bin;$env:Path"
    $p=[Diagnostics.Process]::Start($test)
    if(!$p.WaitForExit(15000) -or $p.ExitCode){throw "native memfs exec_test failure"}
}finally{$child.StandardInput.Close();if(!$child.WaitForExit(10000) -or $child.ExitCode){throw 'native cleanup failed'}}
