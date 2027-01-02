@echo off
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\diagnosticar.ps1" %*
pause
