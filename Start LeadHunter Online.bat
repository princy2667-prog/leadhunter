@echo off
title LeadHunter (online)
rem Double-click to put LeadHunter on the internet through a free Cloudflare Tunnel.
rem Anyone with the link sees the login page; only people you approve get an account.
cd /d "%~dp0"

where cloudflared >nul 2>nul
if errorlevel 1 (
  echo  cloudflared is not installed. Install it once with:
  echo      winget install --id Cloudflare.cloudflared
  echo  then open a new window and run this file again.
  echo.
  pause
  exit /b 1
)

echo  Opening the public link in its own window. Look there for the https://....trycloudflare.com address
echo  and send that address to your sales team. It changes every time you start this file.
start "LeadHunter public link" cmd /k cloudflared tunnel --no-autoupdate --url http://127.0.0.1:8080

call "Start LeadHunter.bat" online
