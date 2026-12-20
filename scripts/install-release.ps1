#Requires -Version 5.1
<#
.SYNOPSIS
  Instala Spotlite desde un paquete release (sin Rust ni compilacion).

.DESCRIPTION
  - Copia spotlite.exe y spotlite-cli.exe junto con uninstall.ps1 y Desinstalar Spotlite.cmd
    a %LOCALAPPDATA%\spotlite\bin (o al -InstallDir indicado).
  - Indexa la carpeta indicada + apps del sistema usando el CLI incluido.
  - Registra la tarea programada "Spotlite" para inicio de sesion y la inicia.

.PARAMETER Roots
  Carpeta a indexar. Default: %USERPROFILE%\Documents. Si se pasan varias separadas por coma,
  se usa la primera (el snapshot actual soporta un solo root).

.PARAMETER InstallDir
  Carpeta destino de los binarios. Default: %LOCALAPPDATA%\spotlite\bin

.PARAMETER SourceDir
  Carpeta que contiene spotlite.exe y spotlite-cli.exe. Default: carpeta del script.

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File .\install-release.ps1
  powershell -NoProfile -ExecutionPolicy Bypass -File .\install-release.ps1 -Roots "C:\Users\User\Documents" -NoAutostart
#>
[CmdletBinding()]
param(
    [string]$Roots = "",
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "spotlite\bin"),
    [string]$SourceDir = $PSScriptRoot,
    [switch]$NoIndex,
    [switch]$NoAutostart,
    [switch]$NoLaunch
)

$ErrorActionPreference = "Stop"

function Get-CanonicalInstallDir {
    param([string]$Path)
    if ([string]::IsNullOrWhiteSpace($Path)) {
        throw "El parametro -InstallDir no puede estar vacio."
    }
    $full = [IO.Path]::GetFullPath($Path)
    $root = [IO.Path]::GetPathRoot($full)
    $trimmed = $full.TrimEnd([char]'\')
    if ([string]::IsNullOrWhiteSpace($trimmed)) {
        throw "El parametro -InstallDir no es una carpeta valida: '$Path'."
    }
    if ($trimmed -ieq $root.TrimEnd([char]'\')) {
        throw "No se permite usar la raiz de unidad ($full) como -InstallDir."
    }
    return $trimmed
}

function Stop-SpotliteProcesses {
    foreach ($procName in @("spotlite", "spotlite-cli")) {
        $procs = @(Get-Process -Name $procName -ErrorAction SilentlyContinue)
        if ($procs.Count -eq 0) { continue }
        $ids = @($procs | ForEach-Object { $_.Id })
        $procs | Stop-Process -Force -ErrorAction SilentlyContinue
        Wait-Process -Id $ids -Timeout 10 -ErrorAction SilentlyContinue
        $alive = @(Get-Process -Name $procName -ErrorAction SilentlyContinue)
        if ($alive.Count -gt 0) {
            $aliveIds = @($alive | ForEach-Object { $_.Id }) -join ", "
            throw "No se pudo cerrar el proceso '$procName' (PID: $aliveIds); sigue en ejecucion."
        }
    }
}

function Copy-WithRetry {
    param([string]$SourcePath, [string]$DestinationPath)
    $maxAttempts = 5
    for ($attempt = 1; $attempt -le $maxAttempts; $attempt++) {
        try {
            Copy-Item -LiteralPath $SourcePath -Destination $DestinationPath -Force -ErrorAction Stop
            return
        } catch {
            if ($attempt -ge $maxAttempts) {
                throw "No se pudo copiar $SourcePath a $DestinationPath tras $maxAttempts intentos: $($_.Exception.Message)"
            }
            Start-Sleep -Milliseconds 300
        }
    }
}

if ([string]::IsNullOrWhiteSpace($SourceDir)) { $SourceDir = $PSScriptRoot }
if ([string]::IsNullOrWhiteSpace($SourceDir)) { throw "No se indico el directorio de origen (-SourceDir)." }

$sourceFull = [IO.Path]::GetFullPath($SourceDir).TrimEnd([char]'\')
$installFull = Get-CanonicalInstallDir -Path $InstallDir

$appSource = Join-Path $sourceFull "spotlite.exe"
$cliSource = Join-Path $sourceFull "spotlite-cli.exe"
if (-not (Test-Path -LiteralPath $appSource -PathType Leaf)) { throw "No se encontro spotlite.exe en $sourceFull" }
if (-not (Test-Path -LiteralPath $cliSource -PathType Leaf)) { throw "No se encontro spotlite-cli.exe en $sourceFull" }

Write-Host "[1/4] Deteniendo instancia previa de Spotlite (si existe)..."
Stop-SpotliteProcesses

Write-Host "[2/4] Copiando binarios a $installFull..."
[void][IO.Directory]::CreateDirectory($installFull)
if ($sourceFull -ine $installFull) {
    Copy-WithRetry -SourcePath $appSource -DestinationPath (Join-Path $installFull "spotlite.exe")
    Copy-WithRetry -SourcePath $cliSource -DestinationPath (Join-Path $installFull "spotlite-cli.exe")
    foreach ($extraName in @("uninstall.ps1", "Desinstalar Spotlite.cmd")) {
        $extraSource = Join-Path $sourceFull $extraName
        if (Test-Path -LiteralPath $extraSource -PathType Leaf) {
            Copy-WithRetry -SourcePath $extraSource -DestinationPath (Join-Path $installFull $extraName)
        }
    }
}

if (-not $NoIndex) {
    if (-not $Roots) { $Roots = Join-Path $env:USERPROFILE "Documents" }
    $rootList = @($Roots -split "," | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    if ($rootList.Count -eq 0) { throw "No se indico una carpeta valida para indexar." }
    $first = $rootList[0]
    if (-not (Test-Path -LiteralPath $first)) { throw "La carpeta a indexar no existe: $first" }
    Write-Host "[3/4] Indexando '$first' + apps del sistema..."
    & (Join-Path $installFull "spotlite-cli.exe") index "$first" --with-apps
    if ($LASTEXITCODE -ne 0) { throw "index fallo (codigo $LASTEXITCODE)" }
} else {
    Write-Host "[3/4] Indexado omitido (-NoIndex). Usa Ajustes > Reindexar ahora al abrir la app."
}

if (-not $NoAutostart) {
    Write-Host "[4/4] Registrando inicio automatico (tarea programada 'Spotlite')..."
    $exe = Join-Path $installFull "spotlite.exe"
    try {
        $currentUser = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
        $action = New-ScheduledTaskAction -Execute $exe -WorkingDirectory $installFull
        $trigger = New-ScheduledTaskTrigger -AtLogOn -User $currentUser
        $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero)
        Register-ScheduledTask -TaskName "Spotlite" -Action $action -Trigger $trigger -Settings $settings -Force -ErrorAction Stop | Out-Null
    } catch {
        Write-Warning "No se pudo registrar la tarea programada 'Spotlite': $($_.Exception.Message). Inicia spotlite.exe manualmente."
    }
} else {
    Write-Host "[4/4] Autostart omitido (-NoAutostart)."
}

if (-not $NoLaunch) {
    Start-Process -FilePath (Join-Path $installFull "spotlite.exe")
}

Write-Host ""
Write-Host "Spotlite instalado en $installFull"
Write-Host "Hotkey: Alt+Space (fallback Ctrl+Shift+Space si Alt+Space esta ocupado)."
Write-Host "Log: $env:LOCALAPPDATA\spotlite\spotlite.log"
$uninstallPath = Join-Path $installFull "uninstall.ps1"
Write-Host "Para desinstalar: powershell -NoProfile -ExecutionPolicy Bypass -File `"$uninstallPath`" -PurgeData"
