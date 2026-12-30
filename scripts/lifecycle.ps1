param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug")
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
function Start-Contender($backing){
    $p=[Diagnostics.ProcessStartInfo]::new($hostExe)
    $p.UseShellExecute=$false
    $p.CreateNoWindow=$true
    $p.RedirectStandardOutput=$true
    $p.RedirectStandardError=$true
    foreach($a in 'mount',$backing,$Drive){$p.ArgumentList.Add($a)}
    [Diagnostics.Process]::Start($p)
}
$pair=@((Start-Contender $path),(Start-Contender $path.ToUpperInvariant()))
try{
    $lines=@($pair | ForEach-Object {$_.StandardOutput.ReadLineAsync()})
    for($i=0;$i -lt 2;$i++){
        $p=$pair[$i]
        $msg=$lines[$i].WaitAsync([timespan]::FromSeconds(15)).GetAwaiter().GetResult()
        if ($msg -eq "mounted $Drive $($volume.uuid) pid=$($p.Id)"){
            if ($script:child){throw 'both launchers succeeded'}
            $script:child=$p
        }else{
            if (!$p.WaitForExit(5000) -or !$p.ExitCode){throw 'contender did not fail'}
            $p.StandardError.ReadToEnd() | Set-Content "$evidence\contender.log"
        }
    }
    $null=Assert-Volume
    & $cli check $path.ToUpperInvariant() --full 2> "$evidence\locked.log"
    if(!$LASTEXITCODE){throw 'offline lock bypassed'}
    try{[IO.File]::Move($path,"$path.moved");throw 'renamed active container'}catch [IO.IOException]{}
    $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $name="50lab-zdrive-$sid-$($Drive[0])"
    foreach($mode in 'idle','abandoned','disconnected'){
        $pipe=[IO.Pipes.NamedPipeClientStream]::new('.',$name,[IO.Pipes.PipeDirection]::InOut)
        try{
            $pipe.Connect(1000)
            if($mode -ne 'idle'){$pipe.Write([Text.Encoding]::ASCII.GetBytes('stats'))}
            if($mode -ne 'disconnected'){Start-Sleep -Milliseconds 650}
            if($mode -ne 'disconnected'){$null=Assert-Volume}
        }finally{$pipe.Dispose()}
        $null=Assert-Volume
    }
    [IO.File]::WriteAllText("$Drive\alive",$run)
    Stop-Fixture
    Start-Fixture
    if([IO.File]::ReadAllText("$Drive\alive") -ne $run){throw 'lost data'}
    Stop-Fixture
    'Lifecycle verified'
}finally{if($child -and !$child.HasExited){Stop-Fixture}}
