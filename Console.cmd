@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0llama-manager\bootstrap.ps1" %*
if errorlevel 1 pause
