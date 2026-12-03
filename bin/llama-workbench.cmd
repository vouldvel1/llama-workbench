@echo off
"%~dp0..\llama-workbench.exe" --home "%~dp0.." %*
exit /b %errorlevel%
