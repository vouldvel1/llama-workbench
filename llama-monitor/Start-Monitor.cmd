@echo off
"%~dp0..\llama-workbench.exe" --home "%~dp0.." web
if errorlevel 1 pause
