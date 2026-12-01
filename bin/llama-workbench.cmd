@echo off
if /I "%~1"=="update" goto update
if /I "%~1"=="check-update" goto checkupdate
if /I "%~1"=="web" goto web
if /I "%~1"=="stop-site" goto stopsite
if /I "%~1"=="status" goto status
call "%~dp0..\Console.cmd" %*
exit /b %errorlevel%
:web
call "%~dp0..\Web.cmd"
exit /b %errorlevel%
:stopsite
call "%~dp0..\Stop-Site.cmd"
exit /b %errorlevel%
:status
call "%~dp0..\Console.cmd" --status
exit /b %errorlevel%

:update
call "%~dp0..\Console.cmd" --update
exit /b %errorlevel%
:checkupdate
call "%~dp0..\Console.cmd" --check-updates
exit /b %errorlevel%
