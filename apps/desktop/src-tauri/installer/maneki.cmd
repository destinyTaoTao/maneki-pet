@echo off
setlocal DisableDelayedExpansion
"%~dp0maneki-runtime.exe" "%~dp0resources\maneki-cli-bundle.mjs" %*
exit /b %errorlevel%
