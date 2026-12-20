#Requires -Version 5.1
<#
.SYNOPSIS
  Instala Spotlite: compila en release, copia los binarios, indexa y crea el inicio automatico.

.DESCRIPTION
  - Compila `spotlite` (overlay) y `spotlite-cli` (indexado/busqueda por consola).
  - Copia ambos .exe junto con uninstall.ps1 y Desinstalar Spotlite.cmd a
    %LOCALAPPDATA%\spotlite\bin.
  - Genera el snapshot por defecto (%LOCALAPPDATA%\spotlite\index\default.bin) con el root
    indicado + accesos directos del menu Inicio/Escritorio + apps UWP/Store.
  - Registra la tarea programada "Spotlite" (inicio de sesion) para arrancar automaticamente.

.PARAMETER Roots
  Carpeta a indexar (por ahora el snapshot soporta un unico root; si se pasan varios se usa el primero).

.PARAMETER NoAutostart
  No registra la tarea programada de inicio automatico.

.PARAMETER NoIndex
  Omite la generacion del snapshot inicial.

.PARAMETER NoLaunch
  No inicia spotlite.exe al terminar la instalacion.

.PARAMETER InstallDir
  Carpeta destino de los binarios. Default: %LOCALAPPDATA%\spotlite\bin

.EXAMPLE
  .\scripts\install.ps1
  .\scripts\install.ps1 -Roots "C:\Users\User\Documents" -NoAutostart -NoLaunch
#>
[CmdletBinding()]
param(
    [string]$Roots = "",
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "spotlite\bin"),
    [switch]$NoAutostart,
    [switch]$NoIndex,
    [switch]$NoLaunch
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot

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

$installFull = Get-CanonicalInstallDir -Path $InstallDir

Write-Host "[1/5] Compilando release..."
Push-Location $repo
try {
    & cargo build --release -p spotlite-app -p spotlite-cli
    if ($LASTEXITCODE -ne 0) { throw "cargo build fallo (codigo $LASTEXITCODE)" }
} finally {
    Pop-Location
}

$sourceFull = [IO.Path]::GetFullPath((Join-Path $repo "target\release")).TrimEnd([char]'\')
$appSource = Join-Path $sourceFull "spotlite.exe"
$cliSource = Join-Path $sourceFull "spotlite-cli.exe"
if (-not (Test-Path -LiteralPath $appSource -PathType Leaf)) { throw "No se encontro spotlite.exe en $sourceFull" }
if (-not (Test-Path -LiteralPath $cliSource -PathType Leaf)) { throw "No se encontro spotlite-cli.exe en $sourceFull" }

Write-Host "[2/5] Deteniendo instancia previa de Spotlite (si existe)..."
Stop-SpotliteProcesses

Write-Host "[3/5] Copiando binarios a $installFull..."
[void][IO.Directory]::CreateDirectory($installFull)
if ($sourceFull -ine $installFull) {
    Copy-WithRetry -SourcePath $appSource -DestinationPath (Join-Path $installFull "spotlite.exe")
    Copy-WithRetry -SourcePath $cliSource -DestinationPath (Join-Path $installFull "spotlite-cli.exe")
    foreach ($extraName in @("uninstall.ps1", "Desinstalar Spotlite.cmd")) {
        $extraCandidates = @((Join-Path $sourceFull $extraName), (Join-Path $PSScriptRoot $extraName))
        foreach ($candidate in $extraCandidates) {
            if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                Copy-WithRetry -SourcePath $candidate -DestinationPath (Join-Path $installFull $extraName)
                break
            }
        }
    }
}

if (-not $NoIndex) {
    if (-not $Roots) { $Roots = Join-Path $env:USERPROFILE "Documents" }
    $rootList = @($Roots -split "," | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    if ($rootList.Count -eq 0) { throw "No se indico una carpeta valida para indexar." }
    $first = $rootList[0]
    if (-not (Test-Path -LiteralPath $first)) { throw "La carpeta a indexar no existe: $first" }
    Write-Host "[4/5] Indexando '$first' + apps del sistema..."
    & (Join-Path $installFull "spotlite-cli.exe") index "$first" --with-apps
    if ($LASTEXITCODE -ne 0) { throw "index fallo (codigo $LASTEXITCODE)" }
} else {
    Write-Host "[4/5] Indexado omitido (-NoIndex)."
}

if (-not $NoAutostart) {
    Write-Host "[5/5] Registrando inicio automatico (tarea programada 'Spotlite')..."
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
    Write-Host "[5/5] Autostart omitido (-NoAutostart)."
}

if (-not $NoLaunch) {
    Start-Process -FilePath (Join-Path $installFull "spotlite.exe")
}

Write-Host "Listo. Hotkey: Alt+Space (fallback Ctrl+Shift+Space si Alt+Space esta ocupado)."
$uninstallPath = Join-Path $installFull "uninstall.ps1"
Write-Host "Para desinstalar: powershell -NoProfile -ExecutionPolicy Bypass -File `"$uninstallPath`" -PurgeData"
