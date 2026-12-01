@echo off
if "%~1"=="" (
 powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0llama-manager\bootstrap.ps1" --choose-ui
) else (
 powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0llama-manager\bootstrap.ps1" %*
)
if errorlevel 1 pause
