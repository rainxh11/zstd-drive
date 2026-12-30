param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug")
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
function Test-Barrier($dir,$label) {
    $ref="$evidence\$label.txt"
    if ($dir -eq "$evidence\ntfs") {
        Get-Manifest $dir | Set-Content $ref
    } else {
        $null=Assert-Volume
        $observed=@(Get-Manifest $dir)
        $observed | Set-Content "$evidence\$label-live.txt"
        if (Compare-Object @(Get-Content $ref) $observed -CaseSensitive) {throw "mismatch after $label"}
    }
}
function Invoke-Workload($dir) {
    $null=[IO.Directory]::CreateDirectory($dir)
    $a="$dir\Mixed.tmp"
    $b="$dir\save.dat"
    [IO.File]::WriteAllBytes($a,[byte[]]::new(65000))
    Test-Barrier $dir create
    $f=[IO.File]::Open($a,'Open','ReadWrite','None')
    try{
        $f.Position=64512
        $patch=[byte[]]::new(4096)
        [Random]::new(47).NextBytes($patch)
        $f.Write($patch)
        $f.Flush($true)
    }finally{$f.Dispose()}
    Test-Barrier $dir boundary
    foreach($size in 65000,90000){
        $f=[IO.File]::Open($a,'Open','ReadWrite','None')
        try{$f.SetLength($size);$f.Flush($true)}finally{$f.Dispose()}
        Test-Barrier $dir "resize-$size"
    }
    $f=[IO.File]::Open($a,'Open','ReadWrite','None')
    try{
        $f.Flush($true)
        try{$x=[IO.File]::OpenRead($a);$x.Dispose();throw 'share exclusion failed'} catch [IO.IOException]{}
    }finally{$f.Dispose()}
    [IO.File]::AppendAllText($a,'xyz')
    Test-Barrier $dir append
    [IO.File]::WriteAllText($b,'old')
    Test-Barrier $dir destination
    [IO.File]::Move($a,$b,$true)
    Test-Barrier $dir replace
    $f=[IO.File]::Open($b,'Open','ReadWrite','ReadWrite')
    try{
        $m=[IO.MemoryMappedFiles.MemoryMappedFile]::CreateFromFile($f,[NullString]::Value,0,[IO.MemoryMappedFiles.MemoryMappedFileAccess]::ReadWrite,[IO.HandleInheritability]::None,$true)
        try {
            $view=$m.CreateViewAccessor()
            try{$view.Write(65533,[long]123456789);$view.Flush()}finally{$view.Dispose()}
        }finally{$m.Dispose()}
        $f.Flush($true)
    }finally{$f.Dispose()}
    Test-Barrier $dir mapped
    $f=[IO.File]::Open($a,'CreateNew','ReadWrite','Delete')
    try{
        $f.WriteByte(88)
        [IO.File]::Delete($a)
        $f.Position=0
        if($f.ReadByte() -ne 88){throw "lost open file"}
    }finally{$f.Dispose()}
    Test-Barrier $dir delete
    1..64 | ForEach-Object -ThrottleLimit 4 -Parallel {
        $n="$using:dir\t$_.tmp"
        [IO.File]::WriteAllText($n,"item $_")
        [IO.File]::Move($n,"$using:dir\$_.dat")
    }
    Test-Barrier $dir parallel
    [IO.Directory]::CreateDirectory("$dir\empty") | Out-Null
    [IO.Directory]::Delete("$dir\empty")
}
function Get-Manifest($dir) {
    Get-ChildItem -Force -Recurse -LiteralPath $dir | Sort-Object FullName | ForEach-Object {
        "$([IO.Path]::GetRelativePath($dir,$_.FullName)) $($_.Length) $((Get-FileHash -LiteralPath $_.FullName).Hash)"
    }
}
function Assert-Manifest{
    $null=Assert-Volume
    $actual=Get-Manifest "$Drive\case"
    if ($actual.Count -ne 65 -or (Compare-Object $expected $actual -CaseSensitive)) {throw "tree mismatch"}
}
try {
    Invoke-Workload "$evidence\ntfs"
    $expected=Get-Manifest "$evidence\ntfs"
    $expected | Set-Content "$evidence\hashes.txt"
    Start-Fixture
    Invoke-Workload "$Drive\case"
    Assert-Manifest
    & "$Bin\denial.exe" "$Drive\case\save.dat"
    if($LASTEXITCODE){throw "access check"}
    foreach($n in @('save.dat:hidden','invalid?')){
        try{[IO.File]::WriteAllText("$Drive\case\$n","unsupported");throw "allowed $n"}catch [IO.IOException]{}catch [UnauthorizedAccessException]{}
    }
    Stop-Fixture
    Start-Fixture
    Assert-Manifest
    Stop-Fixture
    "matrix verified"
}finally{if($child -and !$child.HasExited){Stop-Fixture}}
