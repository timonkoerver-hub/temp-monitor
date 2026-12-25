# Installs the setup, starts the app, updates over it and removes everything again.
# Needs administrator rights. Only for computers without an installed Temp Monitor.
$ErrorActionPreference = 'Stop'

$setup = Get-Item "$PSScriptRoot\..\target\release\TempMonitor-Setup-*.exe"
$folder = "$env:ProgramFiles\TempMonitor"
$app = "$folder\temp-monitor.exe"
if (Test-Path $folder) { throw "Temp Monitor is already installed" }

function Assert($condition, $text) {
    if (-not $condition) { throw "Failed: $text" }
    Write-Host "ok: $text"
}
function Test-Task { schtasks.exe /Query /TN TempMonitor 2>$null | Out-Null; $LASTEXITCODE -eq 0 }
function Install($arguments) {
    $run = Start-Process $setup "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART $arguments" -Wait -PassThru
    Assert ($run.ExitCode -eq 0) "setup ends without an error"
}
function Get-App { Get-Process temp-monitor -ErrorAction SilentlyContinue }

Install '/TASKS=autostart'
$files = 'temp-monitor.exe', 'temp-monitor-stress.exe', 'LICENSE.txt', 'THIRD-PARTY-NOTICES.txt'
foreach ($file in $files) { Assert (Test-Path "$folder\$file") "$file is installed" }
Assert (Test-Task) "task for the start with Windows exists"

Start-Process $app
Start-Sleep 10
Assert (Get-App) "app runs without sensors and without the driver"

Install ''
Assert (-not (Get-App)) "update ends the running app"
Assert (Test-Task) "update keeps the start with Windows"

$stress = & "$folder\temp-monitor-stress.exe" --seconds 2 --cpu
Assert ($stress[-1] -eq 'finished cpu 0') "stress test of the CPU runs without errors"

Start-Process $app
Start-Sleep 5
$uninstaller = Get-Item "$folder\unins*.exe"
Start-Process $uninstaller '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait
# The uninstaller continues as a copy of itself.
for ($wait = 0; $wait -lt 60 -and (Test-Path $folder); $wait++) { Start-Sleep 1 }
Assert (-not (Get-App)) "removal ends the running app"
Assert (-not (Test-Path $folder)) "folder is gone"
Assert (-not (Test-Task)) "task is gone"
# The last query failed on purpose. GitHub would take its exit code for the one of this script.
exit 0
