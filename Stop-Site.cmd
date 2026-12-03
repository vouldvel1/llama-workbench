@echo off
"%~dp0llama-workbench.exe" --home "%~dp0." stop-site %*
if errorlevel 1 pause
