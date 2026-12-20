#Requires -Version 5.1
<#
.SYNOPSIS
  Desinstala Spotlite: quita la tarea de inicio automatico, cierra los procesos y borra los binarios propios.

.DESCRIPTION
  - Valida y canonicaliza -InstallDir; rechaza vacio, raiz de unidad, USERPROFILE, LOCALAPPDATA,
    WINDIR y sus ancestros directos.
  - Detiene spotlite y spotlite-cli; si siguen vivos tras 10 s falla con codigo distinto de 0.
  - Borra solo archivos propios del directorio de instalacion. Si quedan archivos ajenos conserva
    la carpeta y avisa. Si la carpeta queda vacia la elimina. Si el directorio actual esta dentro
    de -InstallDir, mueve el CWD a TEMP antes de borrar.
  - Con -KeepSelfCmd no borra 'Desinstalar Spotlite.cmd'; el wrapper .cmd lo elimina al final.
  - Con -PurgeData borra de %LOCALAPPDATA%\spotlite solo los artefactos conocidos (index, updates,
    frecency.bin, exclusions.json, commands.txt, logs, whats_new.txt, update_error.txt y backups
    exclusions.json.corrupt.*.bak); conserva archivos ajenos y solo elimina la carpeta si queda vacia.
  - Quita la tarea programada indicada por -TaskName; si no existe es inocuo. Con -SkipTask no
    toca el programador de tareas (util para pruebas en sandbox).

.PARAMETER InstallDir
  Carpeta de instalacion de los binarios. Default: %LOCALAPPDATA%\spotlite\bin

.PARAMETER PurgeData
  Borra tambien %LOCALAPPDATA%\spotlite (snapshots y frecency).

.PARAMETER TaskName
  Nombre de la tarea programada de inicio automatico. Default: Spotlite.

.PARAMETER SkipTask
  No consulta ni elimina la tarea programada.

.PARAMETER KeepSelfCmd
  No borra 'Desinstalar Spotlite.cmd' del directorio de instalacion. Lo usa el wrapper .cmd para
  eliminarse a si mismo despues de que PowerShell termine.

.EXAMPLE
  .\scripts\uninstall.ps1
  .\scripts\uninstall.ps1 -PurgeData
#>
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "spotlite\bin"),
    [switch]$PurgeData,
    [string]$TaskName = "Spotlite",
    [switch]$SkipTask,
    [switch]$KeepSelfCmd
)

$ErrorActionPreference = "Stop"

function Get-CanonicalDirectory {
    param([string]$Path, [string]$Name)
    if ([string]::IsNullOrWhiteSpace($Path)) {
        throw "El parametro $Name no puede estar vacio."
    }
    $full = [IO.Path]::GetFullPath($Path)
    $root = [IO.Path]::GetPathRoot($full)
    $trimmed = $full.TrimEnd([char]'\')
    if ([string]::IsNullOrWhiteSpace($trimmed)) {
        throw "El parametro $Name no es una carpeta valida: '$Path'."
    }
    if ($trimmed -ieq $root.TrimEnd([char]'\')) {
        throw "No se permite usar la raiz de unidad ($full) como $Name."
    }
    return $trimmed
}

function Assert-NotProtectedDirectory {
    param([string]$Path, [string]$Name)
    $bases = @($env:USERPROFILE, $env:LOCALAPPDATA, $env:WINDIR)
    $forbidden = New-Object System.Collections.Generic.List[string]
    foreach ($base in $bases) {
        if ([string]::IsNullOrWhiteSpace($base)) { continue }
        try {
            $baseFull = [IO.Path]::GetFullPath($base).TrimEnd([char]'\')
        } catch {
            continue
        }
        if ([string]::IsNullOrWhiteSpace($baseFull)) { continue }
        $forbidden.Add($baseFull)
        $parent = Split-Path -Parent $baseFull
        if ($parent) { $forbidden.Add($parent.TrimEnd([char]'\')) }
    }
    foreach ($candidate in $forbidden) {
        if ($Path -ieq $candidate) {
            throw "No se permite usar la carpeta protegida '$Path' como $Name."
        }
    }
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

function Remove-SpotliteTask {
    param([string]$Name)
    $getCommand = Get-Command -Name "Get-ScheduledTask" -ErrorAction SilentlyContinue
    if ($getCommand) {
        $taskErrors = @()
        $task = $null
        try {
            $task = Get-ScheduledTask -TaskName $Name -ErrorAction SilentlyContinue -ErrorVariable taskErrors
        } catch {
            throw "No se pudo consultar la tarea programada '$Name': $($_.Exception.Message)"
        }
        if (-not $task) {
            $realErrors = @($taskErrors | Where-Object { $_.CategoryInfo.Category -ne [System.Management.Automation.ErrorCategory]::ObjectNotFound })
            if ($realErrors.Count -gt 0) {
                throw "No se pudo consultar la tarea programada '$Name': $($realErrors[0].Exception.Message)"
            }
            Write-Host "  (no habia tarea registrada)"
            return
        }
        try {
            Unregister-ScheduledTask -TaskName $Name -Confirm:$false -ErrorAction Stop
            Write-Host "  Tarea '$Name' eliminada."
        } catch {
            throw "No se pudo eliminar la tarea programada '$Name': $($_.Exception.Message)"
        }
        return
    }

    # Fallback solo si los cmdlets ScheduledTasks no estan disponibles.
    $queryOutput = & schtasks.exe /Query /TN $Name 2>&1
    if ($LASTEXITCODE -ne 0) {
        Write-Host "  (no habia tarea registrada)"
        return
    }
    $deleteOutput = & schtasks.exe /Delete /TN $Name /F 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "schtasks.exe /Delete fallo para '$Name' (codigo $LASTEXITCODE): $($deleteOutput -join ' ')"
    }
    Write-Host "  Tarea '$Name' eliminada."
}

function Remove-OwnedFile {
    param([string]$Directory, [string]$FileName)
    $path = Join-Path $Directory $FileName
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return }
    try {
        Remove-Item -LiteralPath $path -Force -ErrorAction Stop
    } catch {
        throw "No se pudo borrar $path : $($_.Exception.Message)"
    }
}

function Test-PathSameOrInside {
    param([string]$Path, [string]$Base)
    if ([string]::IsNullOrWhiteSpace($Path) -or [string]::IsNullOrWhiteSpace($Base)) { return $false }
    try {
        $candidate = [IO.Path]::GetFullPath($Path).TrimEnd([char]'\')
        $baseFull = [IO.Path]::GetFullPath($Base).TrimEnd([char]'\')
    } catch {
        return $false
    }
    if ([string]::IsNullOrWhiteSpace($candidate) -or [string]::IsNullOrWhiteSpace($baseFull)) { return $false }
    if ($candidate -ieq $baseFull) { return $true }
    return $candidate.StartsWith($baseFull + "\", [StringComparison]::OrdinalIgnoreCase)
}

function Move-OutOfInstallDirIfNeeded {
    param([string]$Directory)
    $candidates = New-Object System.Collections.Generic.List[string]
    try {
        $locationPath = (Get-Location).Path
        if (-not [string]::IsNullOrWhiteSpace($locationPath)) { $candidates.Add($locationPath) }
    } catch { }
    try {
        $processCwd = [Environment]::CurrentDirectory
        if (-not [string]::IsNullOrWhiteSpace($processCwd)) { $candidates.Add($processCwd) }
    } catch { }
    $inside = $false
    foreach ($candidate in $candidates) {
        if (Test-PathSameOrInside -Path $candidate -Base $Directory) {
            $inside = $true
            break
        }
    }
    if (-not $inside) { return }
    $tempPath = $env:TEMP
    if ([string]::IsNullOrWhiteSpace($tempPath)) { $tempPath = [IO.Path]::GetTempPath() }
    Set-Location -LiteralPath $tempPath
    try { [Environment]::CurrentDirectory = $tempPath } catch { }
    Write-Host "  Directorio actual movido a $tempPath para poder borrar $Directory."
}

function Clear-SpotliteData {
    param([string]$DataDirectory)
    if (-not (Test-Path -LiteralPath $DataDirectory -PathType Container)) {
        Write-Host "  No habia datos en $DataDirectory."
        return
    }
    foreach ($subDir in @("index", "updates")) {
        $subPath = Join-Path $DataDirectory $subDir
        if (-not (Test-Path -LiteralPath $subPath -PathType Container)) { continue }
        try {
            Remove-Item -LiteralPath $subPath -Recurse -Force -ErrorAction Stop
            Write-Host "  Eliminado $subPath"
        } catch {
            throw "No se pudo borrar $subPath : $($_.Exception.Message)"
        }
    }
    $knownFiles = @(
        "frecency.bin",
        "exclusions.json",
        "commands.txt",
        "spotlite.log",
        "spotlite.log.old",
        "whats_new.txt",
        "update_error.txt"
    )
    foreach ($fileName in $knownFiles) {
        $filePath = Join-Path $DataDirectory $fileName
        if (-not (Test-Path -LiteralPath $filePath -PathType Leaf)) { continue }
        try {
            Remove-Item -LiteralPath $filePath -Force -ErrorAction Stop
            Write-Host "  Eliminado $filePath"
        } catch {
            throw "No se pudo borrar $filePath : $($_.Exception.Message)"
        }
    }
    $corruptBackups = @(Get-ChildItem -LiteralPath $DataDirectory -File -Force -ErrorAction Stop |
        Where-Object { $_.Name -match '^exclusions\.json\.corrupt\..*\.bak$' })
    foreach ($backup in $corruptBackups) {
        try {
            Remove-Item -LiteralPath $backup.FullName -Force -ErrorAction Stop
            Write-Host "  Eliminado $($backup.FullName)"
        } catch {
            throw "No se pudo borrar $($backup.FullName) : $($_.Exception.Message)"
        }
    }
    $remaining = @(Get-ChildItem -LiteralPath $DataDirectory -Force -ErrorAction Stop)
    if ($remaining.Count -eq 0) {
        try {
            Remove-Item -LiteralPath $DataDirectory -Force -ErrorAction Stop
            Write-Host "  Datos eliminados."
        } catch {
            Write-Warning "No se pudo eliminar $DataDirectory : $($_.Exception.Message)"
        }
    } else {
        Write-Warning "Se conservan $($remaining.Count) archivo(s)/carpeta(s) ajenos en $DataDirectory; solo se borraron los artefactos conocidos."
    }
}

# Validacion previa: sin efectos secundarios antes de rechazar rutas peligrosas.
$installFull = Get-CanonicalDirectory -Path $InstallDir -Name "InstallDir"
Assert-NotProtectedDirectory -Path $installFull -Name "InstallDir"

$dataFull = $null
if ($PurgeData) {
    if ([string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        throw "-PurgeData requiere la variable de entorno LOCALAPPDATA definida."
    }
    $localRaw = [IO.Path]::GetFullPath($env:LOCALAPPDATA)
    $localFull = $localRaw.TrimEnd([char]'\')
    $expectedData = $localFull + "\spotlite"
    $dataFull = [IO.Path]::GetFullPath((Join-Path $localRaw "spotlite")).TrimEnd([char]'\')
    $dataRoot = [IO.Path]::GetPathRoot($dataFull).TrimEnd([char]'\')
    if ([string]::IsNullOrWhiteSpace($dataFull) -or ($dataFull -ieq $dataRoot)) {
        throw "Ruta de datos invalida: '$dataFull'."
    }
    if ($dataFull -ine $expectedData) {
        throw "La ruta de datos '$dataFull' no coincide con la esperada '$expectedData'."
    }
    if ((Split-Path -Leaf $dataFull) -ine "spotlite") {
        throw "La ruta de datos no termina en 'spotlite': '$dataFull'."
    }
}

$ownFiles = @(
    "spotlite.exe",
    "spotlite-cli.exe",
    "uninstall.ps1",
    "spotlite.exe.bak",
    "spotlite-cli.exe.bak",
    "spotlite.exe.new",
    "spotlite-cli.exe.new"
)
if (-not $KeepSelfCmd) {
    $ownFiles += "Desinstalar Spotlite.cmd"
}

if ($SkipTask) {
    Write-Host "[1/3] Tarea programada omitida (-SkipTask)."
} else {
    Write-Host "[1/3] Quitando tarea programada '$TaskName'..."
    Remove-SpotliteTask -Name $TaskName
}

Write-Host "[2/3] Cerrando procesos spotlite y spotlite-cli..."
Stop-SpotliteProcesses

Write-Host "[3/3] Borrando binarios propios en $installFull..."
if (Test-Path -LiteralPath $installFull -PathType Container) {
    Move-OutOfInstallDirIfNeeded -Directory $installFull
    foreach ($ownFile in $ownFiles) {
        Remove-OwnedFile -Directory $installFull -FileName $ownFile
    }
    $remaining = @(Get-ChildItem -LiteralPath $installFull -Force -ErrorAction Stop)
    if ($remaining.Count -eq 0) {
        try {
            Remove-Item -LiteralPath $installFull -Force -ErrorAction Stop
            Write-Host "  Carpeta $installFull eliminada."
        } catch {
            Write-Warning "No se pudo eliminar $installFull (puede estar en uso por el shell invocador): $($_.Exception.Message). El wrapper intentara rmdir si queda vacia."
        }
    } elseif ($KeepSelfCmd -and $remaining.Count -eq 1 -and $remaining[0].Name -ieq "Desinstalar Spotlite.cmd") {
        Write-Host "  Se conserva 'Desinstalar Spotlite.cmd' para que lo elimine el wrapper."
    } else {
        Write-Warning "Se conservan $($remaining.Count) archivo(s) ajeno(s) en $installFull; no se borro la carpeta."
    }
} else {
    Write-Host "  La carpeta $installFull no existe; nada que borrar."
}

if ($PurgeData) {
    Write-Host "Borrando datos en $dataFull..."
    Clear-SpotliteData -DataDirectory $dataFull
}

Write-Host "Listo."
