@echo off
for /f "usebackq tokens=*" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSROOT=%%i"
call "%VSROOT%\Common7\Tools\VsDevCmd.bat" -arch=x64 || exit /b 1
cl /nologo /W4 /WX /Iinclude elysia-ffi\tests\c_smoke.c target\debug\elysia_ffi.dll.lib /Fotarget\debug\c_smoke.obj /Fetarget\debug\c_smoke.exe || exit /b 1
target\debug\c_smoke.exe target\debug\smoke-db
