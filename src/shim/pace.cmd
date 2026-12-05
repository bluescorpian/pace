@echo off
setlocal DisableDelayedExpansion
rem Runs COMMAND under pace, a scheduler for heavy developer commands, when
rem pace is installed; otherwise, or with PACE=0, runs it directly. Either way
rem the command's exit status and output are its own. Written by `pace init cmd`.
rem Usage: pace.cmd COMMAND [ARGS...]
rem
rem No labels or goto: cmd can misread labels in a script checked out with LF
rem line endings. %* is expanded once, on a line of its own: inside parentheses
rem a ")" in an argument would end the block, after an if a "|" or "&" in an
rem argument would escape it, and an emptiness test would be a syntax error
rem for an argument with a quote inside it. pace.exe --version runs in a cmd
rem of its own: a pace.exe Windows cannot start, run straight on the left of a
rem pipe, ends this whole script with status 255 before the command runs.
set "pace_shim_pre="
if not "%PACE%"=="0" (
    where pace.exe >nul 2>nul && (
        cmd /d /c pace.exe --version <nul 2>nul | findstr /b /c:"pace " >nul
        if not errorlevel 1 set "pace_shim_pre=pace.exe --"
    )
)
rem %*, not call %*: call expands %% a second time and doubles carets. A
rem command script such as pnpm.cmd takes this one over and does not return,
rem which leaves its own exit status as this script's.
%pace_shim_pre% %*
exit /b %errorlevel%
