@echo off
title MouseKeyCross - Mo Windows Firewall (Run as Administrator)
echo Dang mo cong mang cho MouseKeyCross v0.2.0:
echo   - UDP 24800-24801: Chuot, ban phim & tu dong tim kiem LAN
echo   - TCP 24802      : Dong bo Clipboard (chu/anh) & gui file nhanh
echo   - UDP 24803      : Truyen am thanh WASAPI qua Wi-Fi
echo.
netsh advfirewall firewall delete rule name="MouseKeyCross UDP" >nul 2>&1
netsh advfirewall firewall delete rule name="MouseKeyCross TCP Sync" >nul 2>&1
netsh advfirewall firewall delete rule name="MouseKeyCross Audio" >nul 2>&1

netsh advfirewall firewall add rule name="MouseKeyCross UDP" dir=in action=allow protocol=UDP localport=24800-24801 profile=any
netsh advfirewall firewall add rule name="MouseKeyCross TCP Sync" dir=in action=allow protocol=TCP localport=24802 profile=any
netsh advfirewall firewall add rule name="MouseKeyCross Audio" dir=in action=allow protocol=UDP localport=24803 profile=any
if %errorlevel% neq 0 (
    echo.
    echo [LOI] Hay chuot phai vao file allow-firewall.bat va chon "Run as administrator"!
    pause
    exit /b 1
)
echo.
echo [OK] Da mo thanh cong Windows Firewall (Private + Public) cho MouseKeyCross v0.2.0!
pause
