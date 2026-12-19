#Requires -Version 5.1
<#
.SYNOPSIS
  Instala Spotlite: compila en release, copia los binarios, indexa y crea el inicio automático.

.DESCRIPTION
  - Compila `spotlite` (overlay) y `spotlite-cli` (indexado/búsqueda por consola).
  - Copia ambos .exe a %LOCALAPPDATA%\spotlite\bin.
  - Genera el snapshot por defecto (%LOCALAPPDATA%\spotlite\index\default.bin) con el root
    indicado + accesos directos del menú Inicio/Escritorio + apps UWP/Store.
  - Registra la tarea programada "Spotlite" (schtasks /SC ONLOGON) para arrancar al iniciar sesión.

.PARAMETER Roots
  Carpeta a indexar (por ahora el snapshot soporta un único root; si pasás varios se usa el primero).

.PARAMETER InstallDir
  Carpeta destino de los binarios. Default: %LOCALAPPDATA%\spotlite\bin

.EXAMPLE
  .\scripts\install.ps1
  .\scripts\install.ps1 -Roots "C:\Users\User\Documents" -NoAutostart
#>
[CmdletBinding()]
param(
    [string]$Roots = "",
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "spotlite\bin"),
    [switch]$NoAutostart,
    [switch]$NoIndex
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot

Write-Host "[1/4] Compilando release..."
Push-Location $repo
try {
    & cargo build --release -p spotlite-app -p spotlite-cli
    if ($LASTEXITCODE -ne 0) { throw "cargo build fallo (codigo $LASTEXITCODE)" }
} finally {
    Pop-Location
}

Write-Host "[2/4] Copiando binarios a $InstallDir..."
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
Copy-Item (Join-Path $repo "target\release\spotlite.exe") $InstallDir -Force
Copy-Item (Join-Path $repo "target\release\spotlite-cli.exe") $InstallDir -Force

if (-not $NoIndex) {
    if (-not $Roots) { $Roots = Join-Path $env:USERPROFILE "Documents" }
    $rootList = @($Roots -split "," | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $first = $rootList[0]
    Write-Host "[3/4] Indexando '$first' + apps del sistema..."
    & (Join-Path $InstallDir "spotlite-cli.exe") index "$first" --with-apps
    if ($LASTEXITCODE -ne 0) { throw "index fallo (codigo $LASTEXITCODE)" }
} else {
    Write-Host "[3/4] Indexado omitido (-NoIndex)."
}

if (-not $NoAutostart) {
    Write-Host "[4/4] Registrando inicio automatico (tarea programada 'Spotlite')..."
    $exe = Join-Path $InstallDir "spotlite.exe"
    & schtasks.exe /Create /TN "Spotlite" /SC ONLOGON /TR "`"$exe`"" /F | Out-Host
    if ($LASTEXITCODE -ne 0) {
        Write-Warning "No se pudo crear la tarea programada. Inicia spotlite.exe manualmente."
    } else {
        Start-Process -FilePath $exe -WindowStyle Hidden
    }
} else {
    Write-Host "[4/4] Autostart omitido (-NoAutostart)."
}

Write-Host "Listo. Hotkey: Alt+Space (fallback Ctrl+Shift+Space si Alt+Space esta ocupado)."
