#Requires -Version 5.1
<#
.SYNOPSIS
  Desinstala Spotlite: quita la tarea de inicio automático, cierra el proceso y borra los binarios.

.PARAMETER PurgeData
  Borra tambien %LOCALAPPDATA%\spotlite (snapshots y frecency).

.EXAMPLE
  .\scripts\uninstall.ps1
  .\scripts\uninstall.ps1 -PurgeData
#>
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "spotlite\bin"),
    [switch]$PurgeData
)

$ErrorActionPreference = "Continue"

Write-Host "[1/3] Quitando tarea programada 'Spotlite'..."
& schtasks.exe /Delete /TN "Spotlite" /F 2>$null | Out-Null
if ($LASTEXITCODE -ne 0) { Write-Host "  (no habia tarea registrada)" }

Write-Host "[2/3] Cerrando proceso spotlite..."
Get-Process -Name "spotlite" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

Write-Host "[3/3] Borrando binarios en $InstallDir..."
if (Test-Path $InstallDir) { Remove-Item -Recurse -Force $InstallDir }

if ($PurgeData) {
    $data = Join-Path $env:LOCALAPPDATA "spotlite"
    Write-Host "Borrando datos (snapshots y frecency) en $data..."
    if (Test-Path $data) { Remove-Item -Recurse -Force $data }
}

Write-Host "Listo."
