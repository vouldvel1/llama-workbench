@echo off
"%~dp0..\llama-workbench.exe" --home "%~dp0.." stop %*
if errorlevel 1 pause
