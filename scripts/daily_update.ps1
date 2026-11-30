# Нощно обновяване на bulgaria_osint: последните дни от ТР и поръчките, новите дарения и декларации,
# пресмятане на анализите и известия за наблюдаваните обекти. След успешно обновяване — копие на базата в <Data>\backup (последните 3).
# Регистрира се веднъж (от папката на проекта):
#   schtasks /Create /TN "bulgaria_osint daily" /SC DAILY /ST 03:00 /TR "powershell -NoProfile -ExecutionPolicy Bypass -File \"$PWD\scripts\daily_update.ps1\""
# Премахване:  schtasks /Delete /TN "bulgaria_osint daily" /F
param(
  [string]$Data = $env:BGOSINT_DATA,
  [string]$Db = $env:BGOSINT_DB
)
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)
if (-not $Data) { $Data = "data" }
if (-not $Db) { $Db = "bgosint.db" }
$log = Join-Path $Data "daily.log"
New-Item -ItemType Directory -Force $Data | Out-Null
"=== $(Get-Date -Format s)" | Add-Content -Encoding utf8 $log
& .\.venv\Scripts\python.exe -m bgosint daily --data $Data --db $Db 2>&1 | Add-Content -Encoding utf8 $log
if ($LASTEXITCODE -eq 0) {
  & .\.venv\Scripts\python.exe -m bgosint backup --data $Data --db $Db 2>&1 | Add-Content -Encoding utf8 $log
}
