@echo off
title mouse-key-cross - HOST (Lap A)
echo Dang khoi dong che do HOST (Lap A - cam chuot & ban phim)...
if exist "%~dp0mouse-key-cross.exe" (
    "%~dp0mouse-key-cross.exe" host --edge right
) else (
    "%~dp0target\release\mouse-key-cross.exe" host --edge right
)
pause
