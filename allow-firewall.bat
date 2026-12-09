@echo off
title Mo Windows Firewall cho mouse-key-cross (UDP 24800-24801)
echo Dang them rule Windows Firewall cho UDP port 24800-24801 (Private + Public)...
netsh advfirewall firewall delete rule name="mouse-key-cross UDP" >nul 2>&1
netsh advfirewall firewall add rule name="mouse-key-cross UDP" dir=in action=allow protocol=UDP localport=24800-24801 profile=any
if %errorlevel% equ 0 (
    echo [OK] Da mo thanh cong UDP 24800-24801 tren Windows Firewall!
) else (
    echo [LOI] Can chay file nay bang quyen Administrator: Chuot phai -^> Run as administrator.
)
pause
