@echo off
title mouse-key-cross - CLIENT (Lap B)
echo Dang khoi dong che do CLIENT (Lap B - nhan dieu khien)...
if exist "%~dp0mouse-key-cross.exe" (
    "%~dp0mouse-key-cross.exe" client
) else (
    "%~dp0target\release\mouse-key-cross.exe" client
)
pause
