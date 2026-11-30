# Стартира bulgaria_osint: при първо пускане подготвя Python средата и сваля готовата база от GitHub (release).
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

if (-not (Get-Command python -ErrorAction SilentlyContinue) -and -not (Test-Path .venv)) {
  Write-Host "Липсва Python. Инсталирайте го с: winget install Python.Python.3.12" -ForegroundColor Red
  exit 1
}
if (-not (Test-Path .venv)) { python -m venv .venv }
& .\.venv\Scripts\python.exe -m pip install -q -r requirements.txt

# Базата и данните могат да са на друг диск: $env:BGOSINT_DB / $env:BGOSINT_DATA (вижте README).
if ($env:BGOSINT_DB) {
  if (-not (Test-Path $env:BGOSINT_DB)) { Write-Host "Липсва базата $env:BGOSINT_DB (BGOSINT_DB)." -ForegroundColor Red; exit 1 }
} elseif (-not (Test-Path bgosint.db)) {
  Write-Host "Свалям базата с данни от GitHub (последния release)..."
  gh release download --pattern "bgosint-db.zip" --dir . --clobber   # частно repo: нужен е вход с `gh auth login`
  Expand-Archive bgosint-db.zip -DestinationPath . -Force
  Remove-Item bgosint-db.zip
}

Start-Process "http://127.0.0.1:8000"
& .\.venv\Scripts\uvicorn.exe bgosint.app:app --host 127.0.0.1 --port 8000
