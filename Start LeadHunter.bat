@echo off
title LeadHunter
rem Double-click to start LeadHunter for the office network.
rem Email settings (SMTP_*) are read from Windows environment variables; never put the password in this file.
cd /d "%~dp0"

rem "Start LeadHunter Online.bat" passes "online": then only this PC (and the tunnel) can reach the server.
set "HOST=0.0.0.0"
if /i "%~1"=="online" set "HOST=127.0.0.1"

if not exist "target\release\leadhunter.exe" (
  echo  LeadHunter is not built yet. In this folder run:  cargo build --release
  echo.
  pause
  exit /b 1
)

rem Crawls use Blood Browser, which runs in WSL (Ubuntu) on port 9222.
rem To crawl with Chrome instead, change the next line to:  set "BLOOD_PORT="
set "BLOOD_PORT=9222"
set "BROWSER="
if not defined BLOOD_PORT goto blood_done
set "BROWSER=--browser-url http://127.0.0.1:%BLOOD_PORT%"
curl.exe -s -o nul -m 2 http://127.0.0.1:%BLOOD_PORT%/json/version && goto blood_done
echo  Starting Blood Browser in its own window ^(leave it open^)...
start "Blood Browser" /min wsl.exe -d Ubuntu --exec /home/err/.local/bin/blood-browser serve --cdp --port %BLOOD_PORT%
for /l %%i in (1,1,30) do (
  curl.exe -s -o nul -m 2 http://127.0.0.1:%BLOOD_PORT%/json/version && goto blood_done
  ping -n 2 127.0.0.1 >nul
)
echo.
echo  Blood Browser did not start within 30 seconds, so crawls would fail.
echo  Check that WSL works: open PowerShell and run  wsl -d Ubuntu
echo.
pause
exit /b 1
:blood_done

set "IP="
for /f "usebackq delims=" %%a in (`powershell -NoProfile -Command "Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.InterfaceAlias -notmatch 'vEthernet|Loopback|WSL' -and $_.IPAddress -notmatch '^(127|169\.254)\.' } | Select-Object -First 1 -ExpandProperty IPAddress"`) do set "IP=%%a"

echo.
echo  ==============================================================
echo   LeadHunter is starting
if /i "%~1"=="online" (
  echo   Public link:     see the "LeadHunter public link" window ^(https://....trycloudflare.com^)
) else if defined IP (
  echo   Employees open:  http://%IP%:8080
) else (
  echo   Employees open:  http://THIS-PC-ADDRESS:8080   ^(run ipconfig to find it^)
)
echo   On this PC:      http://127.0.0.1:8080
if defined BLOOD_PORT (echo   Crawls use:      Blood Browser) else (echo   Crawls use:      Chrome)
echo.
echo   Keep this window open while the team works.
echo   Close it to stop LeadHunter.
echo  ==============================================================
echo.

rem Open the dashboard here once the server has had a moment to start.
start "" /min cmd /c "timeout /t 3 /nobreak >nul & start http://127.0.0.1:8080"

"target\release\leadhunter.exe" serve --host %HOST% %BROWSER%

echo.
echo  LeadHunter has stopped.
pause
