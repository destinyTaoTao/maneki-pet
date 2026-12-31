@echo off
setlocal DisableDelayedExpansion
set "ERRORLEVEL="
"%~dp0maneki.exe" %*
exit /b %errorlevel%
