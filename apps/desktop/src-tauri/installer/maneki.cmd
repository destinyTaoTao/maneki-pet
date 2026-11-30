@echo off
setlocal DisableDelayedExpansion
set "ERRORLEVEL="
"%~dp0maneki-runtime.exe" "%~dp0resources\maneki-cli-bundle.mjs" %*
exit /b %errorlevel%
