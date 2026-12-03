@echo off
"%~dp0llama-workbench.exe" --home "%~dp0." console %*
if errorlevel 1 pause
