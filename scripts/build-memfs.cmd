@echo off
setlocal
if not exist target\upstream (git clone -q --branch v2.1 --depth 1 https://github.com/winfsp/winfsp.git target\upstream || exit /b 1)
git -C target\upstream rev-parse HEAD | findstr /b ddca7bd5481857a65ba552f643b8776fd070836f >nul || exit /b 1
call "%ProgramFiles(x86)%\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" || exit /b 1
pushd target
cl /nologo /EHsc /std:c++17 /DMEMFS_STANDALONE /DUNICODE /D_UNICODE /I upstream\inc upstream\tst\memfs\memfs.cpp upstream\tst\memfs\memfs-main.c "%~1\winfsp-x64.lib" advapi32.lib /Fe:memfs.exe
exit /b %errorlevel%
