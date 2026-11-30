@echo off
rem Public site: anonymous visitors get search, profiles, contracts, buyers, EU funds and sources only
rem (no red flags, no name matches); everything else needs a login. Listens on this computer only;
rem Tailscale Funnel publishes it:  tailscale funnel --bg 8001
rem Database: first argument, else BGOSINT_DB, else bgosint.db next to the app.
cd /d "%~dp0"
if not "%~1"=="" set BGOSINT_DB=%~1
set BGOSINT_PUBLIC=1
.venv\Scripts\uvicorn.exe bgosint.app:app --host 127.0.0.1 --port 8001
pause
