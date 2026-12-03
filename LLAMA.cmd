@echo off
"%~dp0llama-workbench.exe" --home "%~dp0."  %*
if errorlevel 1 pause
