$ErrorActionPreference = 'Stop'
$vs = & "C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$vs) {throw 'MSVC x64 build tools required'}
Import-Module "$vs\Common7\Tools\Microsoft.VisualStudio.DevShell.dll"
Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64' | Out-Null
$env:BINDGEN_EXTRA_CLANG_ARGS = (($env:INCLUDE.Split(';') | Where-Object {$_} | ForEach-Object { '-I"' + $_.Replace('\','/') + '"' }) -join ' ')
if ($args.Count) { cargo @args; exit $LASTEXITCODE }
