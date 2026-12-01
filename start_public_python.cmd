@echo off
rem Old Python version of the public site (for rollback). Public site: anonymous visitors get search, profiles, contracts, buyers, EU funds and sources only
rem (no red flags, no name matches); everything else needs a login. Listens on this computer only;
rem Tailscale Funnel publishes it:  tailscale funnel --bg 8001
rem Database: first argument, else D:\osint\bgosint.db.
cd /d "%~dp0"
set BGOSINT_DB=D:\osint\bgosint.db
if not "%~1"=="" set BGOSINT_DB=%~1
set BGOSINT_PUBLIC=1
.venv\Scripts\uvicorn.exe bgosint.app:app --host 127.0.0.1 --port 8001
pause
