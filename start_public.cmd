@echo off
rem Public site: anonymous visitors see search, profiles, contracts, buyers, EU funds and sources;
rem everything else needs a login. Listens on this computer only; publish with: tailscale funnel --bg 8001
rem Database: first argument, else D:\osint\bgosint.db. pdfium.dll must sit next to bgosint.exe.
cd /d "%~dp0"
set BGOSINT_DB=D:\osint\bgosint.db
if not "%~1"=="" set BGOSINT_DB=%~1
set BGOSINT_WEB=%~dp0web
D:\osint\bin\bgosint.exe serve --public --addr 127.0.0.1:8001
pause
