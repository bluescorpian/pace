@echo off
rem Runs COMMAND under pace, a scheduler for heavy developer commands, when
rem pace is installed; otherwise, or with PACE=0, runs it directly. Either way
rem the command's exit status and output are its own. Written by `pace init cmd`.
rem Usage: pace.cmd COMMAND [ARGS...]
if "%~1"=="" (echo usage: %~nx0 COMMAND [ARGS...] 1>&2& exit /b 2)
if "%PACE%"=="0" goto bare
where pace.exe >nul 2>nul || goto bare
pace.exe --version 2>nul | findstr /b /c:"pace " >nul || goto bare
pace.exe -- %*
exit /b %errorlevel%
:bare
%*
exit /b %errorlevel%
