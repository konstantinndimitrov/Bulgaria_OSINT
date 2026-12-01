@echo off
rem Public site (Rust): anonymous visitors get search, profiles, contracts, buyers, EU funds and sources only
rem (no red flags, no name matches); everything else needs a login. Listens on this computer only;
rem Tailscale Funnel publishes it:  tailscale funnel --bg 8001
rem Database: first argument, else D:\osint\bgosint.db. Rollback to Python: start_public_python.cmd
rem The program and pdfium.dll (PDF reading) are in D:\osint\bin (built with: cd rust ^&^& cargo build --release).
cd /d "%~dp0"
set BGOSINT_DB=D:\osint\bgosint.db
if not "%~1"=="" set BGOSINT_DB=%~1
set BGOSINT_WEB=%~dp0bgosint
D:\osint\bin\bgosint.exe serve --public --addr 127.0.0.1:8001
pause
