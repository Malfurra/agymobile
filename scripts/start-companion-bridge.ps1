param(
  [switch]$InstallAgy,
  [int]$Port = 18787
)

$ErrorActionPreference = "Stop"

$agyBin = Get-Command "agy" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $agyBin -and (Test-Path "$env:LOCALAPPDATA\agy\bin\agy.exe")) {
  $agyBin = "$env:LOCALAPPDATA\agy\bin\agy.exe"
}

if (-not $agyBin) {
  if ($InstallAgy) {
    Write-Host "Installing official Antigravity CLI (agy)..."
    Invoke-RestMethod "https://antigravity.google/cli/install.ps1" | Invoke-Expression
    if (Test-Path "$env:LOCALAPPDATA\agy\bin\agy.exe") {
      $agyBin = "$env:LOCALAPPDATA\agy\bin\agy.exe"
    }
  } else {
    Write-Warning "Antigravity CLI (agy) belum terpasang di PC ini."
    Write-Host "Jalankan ulang dengan -InstallAgy atau pasang manual:"
    Write-Host "  irm https://antigravity.google/cli/install.ps1 | iex"
    Write-Host "Lalu jalankan 'agy' sekali di terminal untuk login akun Google AI Pro/Ultra Anda."
    Write-Host ""
  }
}

$env:SUKICODE_BRIDGE_PORT = "$Port"
if ($agyBin) {
  $env:AGY_BIN = $agyBin
}

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$bridgeEntry = Join-Path (Split-Path -Parent $scriptDir) "companion-bridge\server.mjs"
node $bridgeEntry
