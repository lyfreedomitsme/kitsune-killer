@echo off
rem Kitsune Killer: @TOOL@ goes through the tunnel while it is on. Written by Kitsune Killer, removed by its checkbox.
setlocal
set "PT_SELF=%~dp0"
set "PT_REAL="
for /f "delims=" %%i in ('where @TOOL@.cmd @TOOL@.exe @TOOL@.bat 2^>nul') do call :pick "%%i"
if not defined PT_REAL goto missing
set "PT_STATE=%~dp0..\cli-proxy"
if not exist "%PT_STATE%" goto run
set /p PT_PROXY=<"%PT_STATE%"
set "HTTPS_PROXY=%PT_PROXY%"
set "https_proxy=%PT_PROXY%"
set "NO_PROXY=localhost,127.0.0.1,::1"
set "no_proxy=localhost,127.0.0.1,::1"
:run
call "%PT_REAL%" %*
exit /b %ERRORLEVEL%
:pick
if defined PT_REAL goto :eof
if /i "%~dp1"=="%PT_SELF%" goto :eof
set "PT_REAL=%~1"
goto :eof
:missing
echo Kitsune Killer: @TOOL@ not found in PATH 1>&2
exit /b 9009
