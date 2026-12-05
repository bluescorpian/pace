@echo off
setlocal DisableDelayedExpansion
rem Runs COMMAND under pace, a scheduler for heavy developer commands, when
rem pace is installed; otherwise, or with PACE=0, runs it directly. Either way
rem the command's exit status and output are its own. Written by `pace init cmd`.
rem Usage: pace.cmd COMMAND [ARGS...]
rem
rem No labels or goto: cmd can misread labels in a script checked out with LF
rem line endings. %* never sits inside parentheses, where a ")" in an argument
rem would end the block, and is not tested for emptiness, which an argument
rem with a quote inside it would turn into a syntax error.
set "pace_shim_use="
if not "%PACE%"=="0" (
    where pace.exe >nul 2>nul && (
        pace.exe --version <nul 2>nul | findstr /b /c:"pace " >nul
        if not errorlevel 1 set "pace_shim_use=1"
    )
)
rem %*, not call %*: call expands %% a second time and doubles carets. A
rem command script such as pnpm.cmd takes this one over and does not return,
rem which leaves its own exit status as this script's.
if defined pace_shim_use pace.exe -- %*
if not defined pace_shim_use %*
exit /b %errorlevel%
