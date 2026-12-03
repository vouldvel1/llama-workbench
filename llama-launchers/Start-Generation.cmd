@echo off
"%~dp0..\llama-workbench.exe" --home "%~dp0.." start %*
if errorlevel 1 pause
