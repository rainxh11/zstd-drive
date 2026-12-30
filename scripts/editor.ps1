param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug",$Vim='C:\Program Files\Git\usr\bin\vim.exe')
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
$destination="$evidence\shell"
$null=New-Item -ItemType Directory $destination
$file="$Drive\example.txt"
try {
    Start-Fixture
    [IO.File]::WriteAllText($file,"before`r`n")
    $info=[Diagnostics.ProcessStartInfo]::new($Vim)
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $info.WorkingDirectory="$Drive\"
    $info.RedirectStandardInput=$true
    $info.RedirectStandardError=$true
    foreach($option in '-u','NONE','-U','NONE','-i','NONE','-n','-es','-N','-c','set fileformat=dos','-c','%s/before/after/','-c','wq','example.txt'){
        $info.ArgumentList.Add($option)
    }
    $editor=[Diagnostics.Process]::Start($info)
    $editor.StandardInput.Close()
    if(!$editor.WaitForExit(15000)){throw 'editor timeout'}
    if($editor.ExitCode){throw "Vim failed $($editor.StandardError.ReadToEnd())"}
    if([IO.File]::ReadAllText($file) -cne "after`r`n"){throw 'Vim result'}
    $digest=(Get-FileHash $file).Hash
    $null=Assert-Volume
    $shell=New-Object -ComObject Shell.Application
    $item=$shell.NameSpace("$Drive\").ParseName('example.txt')
    $shell.NameSpace($destination).CopyHere($item,0x614)
    $copy="$destination\example.txt"
    for($i=0;$i -lt 200;$i++){
        if([IO.File]::Exists($copy) -and [IO.FileInfo]::new($copy).Length -eq 7){break}
        Start-Sleep -Milliseconds 25
    }
    if((Get-FileHash $copy).Hash -ne $digest){throw 'Explorer shell copy mismatch'}
    Stop-Fixture
    Start-Fixture
    if((Get-FileHash $file).Hash -ne $digest){throw 'remount mismatch'}
    Stop-Fixture
    "Editor and Explorer Shell verified $digest" | Tee-Object "$evidence\editor.log"
}finally{if($child -and !$child.HasExited){Stop-Fixture}}
