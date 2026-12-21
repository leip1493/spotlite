#Requires -Version 5.1
<#
.SYNOPSIS
  Desinstala Spotlite: quita la tarea de inicio automático, cierra los procesos y borra los binarios propios.

.DESCRIPTION
  - Valida y canonicaliza -InstallDir; rechaza vacío, raíz de unidad y carpetas protegidas
    (USERPROFILE, LOCALAPPDATA, APPDATA, WINDIR, ProgramFiles, ProgramFiles(x86),
    MyDocuments/Documents, Desktop, ProgramData, SystemRoot y sus ancestros directos).
  - Detiene spotlite y spotlite-cli; si siguen vivos tras 10 s falla con código distinto de 0.
  - Borra solo archivos propios del directorio de instalación (uninstall.ps1 al final, para poder
    reintentar si otro archivo está bloqueado). Si quedan archivos ajenos conserva la carpeta y
    avisa. Si la carpeta queda vacía la elimina. Si el directorio actual está dentro de
    -InstallDir, mueve el CWD a TEMP antes de borrar.
  - Antes de borrar un .lnk listado en shortcuts.txt verifica que esté dentro de las carpetas
    permitidas (Programs, CommonPrograms, Desktop, CommonDesktopDirectory) y que su TargetPath
    sea exactamente <InstallDir>\spotlite.exe. Si no, no lo borra y avisa.
  - Con -KeepSelfCmd no borra 'Desinstalar Spotlite.cmd'; el wrapper .cmd lo elimina al final.
  - Con -PurgeData borra de %LOCALAPPDATA%\spotlite solo los artefactos conocidos (index, updates,
    frecency.bin, exclusions.json, commands.txt, logs, whats_new.txt, update_error.txt y backups
    exclusions.json.corrupt.*.bak); conserva archivos ajenos y solo elimina la carpeta si queda
    vacía. El puntero data-dir.txt se borra únicamente después de que la purga termine sin
    excepción; si la purga falla (por ejemplo, un archivo bloqueado), el puntero se conserva.
  - Quita la tarea programada indicada por -TaskName; si no existe es inocuo. Con -SkipTask no
    toca el programador de tareas (útil para pruebas en sandbox).

.PARAMETER InstallDir
  Carpeta de instalación de los binarios. Default: %LOCALAPPDATA%\spotlite\bin

.PARAMETER PurgeData
  Borra también %LOCALAPPDATA%\spotlite (snapshots y frecency).

.PARAMETER TaskName
  Nombre de la tarea programada de inicio automático. Default: Spotlite.

.PARAMETER SkipTask
  No consulta ni elimina la tarea programada.

.PARAMETER KeepSelfCmd
  No borra 'Desinstalar Spotlite.cmd' del directorio de instalación. Lo usa el wrapper .cmd para
  eliminarse a sí mismo después de que PowerShell termine.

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
    [switch]$KeepSelfCmd,
    [string]$StageLogPath = ""
)

$ErrorActionPreference = "Stop"
try {
    [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
} catch { }
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Append-StageLog {
    param([string]$Line)
    if ([string]::IsNullOrWhiteSpace($StageLogPath)) { return }
    $encoding = New-Object System.Text.UTF8Encoding($false)
    $payload = $encoding.GetBytes($Line + [Environment]::NewLine)
    try {
        $parent = [IO.Path]::GetDirectoryName($StageLogPath)
        if (-not [string]::IsNullOrWhiteSpace($parent) -and -not [IO.Directory]::Exists($parent)) {
            [void][IO.Directory]::CreateDirectory($parent)
        }
    } catch { }
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        $stream = $null
        try {
            $stream = New-Object System.IO.FileStream($StageLogPath, [IO.FileMode]::Append, [IO.FileAccess]::Write, [IO.FileShare]::ReadWrite)
            $stream.Write($payload, 0, $payload.Length)
            $stream.Flush()
            return
        } catch {
            if ($attempt -ge 3) { return }
            Start-Sleep -Milliseconds 30
        } finally {
            if ($null -ne $stream) { try { $stream.Dispose() } catch { } }
        }
    }
}

function Write-Stage {
    param([string]$Text)
    [Console]::Out.WriteLine("[STAGE] $Text")
    try { Append-StageLog -Line "[STAGE] $Text" } catch { }
}

# Escritura atómica: escribe a <ruta>.tmp.<pid> en UTF-8 sin BOM y reemplaza el destino.
function Write-TextFileAtomic {
    param([string]$Path, [string]$Content)
    $tempPath = "${Path}.tmp.$PID"
    try {
        [IO.File]::WriteAllText($tempPath, $Content, $utf8NoBom)
        if ([IO.File]::Exists($Path)) {
            try {
                [IO.File]::Replace($tempPath, $Path, $null)
            } catch {
                Move-Item -LiteralPath $tempPath -Destination $Path -Force -ErrorAction Stop
            }
        } else {
            Move-Item -LiteralPath $tempPath -Destination $Path -Force -ErrorAction Stop
        }
    } catch {
        if ([IO.File]::Exists($tempPath)) {
            try { Remove-Item -LiteralPath $tempPath -Force -ErrorAction SilentlyContinue } catch { }
        }
        throw "No se pudo escribir $Path de forma atómica: $($_.Exception.Message)"
    }
}

function Write-LinesFileAtomic {
    param([string]$Path, [string[]]$Lines)
    $newline = [Environment]::NewLine
    $content = ""
    if ($Lines -and $Lines.Count -gt 0) {
        $content = ($Lines -join $newline) + $newline
    }
    Write-TextFileAtomic -Path $Path -Content $content
}

function Get-CanonicalDirectory {
    param([string]$Path, [string]$Name)
    if ([string]::IsNullOrWhiteSpace($Path)) {
        throw "El parámetro $Name no puede estar vacío."
    }
    $full = [IO.Path]::GetFullPath($Path)
    $root = [IO.Path]::GetPathRoot($full)
    $trimmed = $full.TrimEnd([char]'\')
    if ([string]::IsNullOrWhiteSpace($trimmed)) {
        throw "El parámetro $Name no es una carpeta válida: '$Path'."
    }
    if ($trimmed -ieq $root.TrimEnd([char]'\')) {
        throw "No se permite usar la raíz de unidad ($full) como $Name."
    }
    return $trimmed
}

function Get-ProtectedDirectories {
    $forbidden = New-Object System.Collections.Generic.List[string]
    $seen = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
    $addPath = {
        param([string]$Candidate)
        if ([string]::IsNullOrWhiteSpace($Candidate)) { return }
        try {
            $full = [IO.Path]::GetFullPath($Candidate).TrimEnd([char]'\')
        } catch {
            return
        }
        if ([string]::IsNullOrWhiteSpace($full)) { return }
        if ($seen.Add($full)) { [void]$forbidden.Add($full) }
    }
    foreach ($base in @(
        $env:USERPROFILE,
        $env:LOCALAPPDATA,
        $env:APPDATA,
        $env:WINDIR,
        $env:ProgramFiles,
        ${env:ProgramFiles(x86)},
        $env:ProgramData,
        $env:SystemRoot
    )) {
        & $addPath $base
    }
    foreach ($folder in @("MyDocuments", "Desktop")) {
        try { $special = [Environment]::GetFolderPath($folder) } catch { $special = $null }
        if ($special) { & $addPath $special }
    }
    foreach ($base in @($env:USERPROFILE, $env:LOCALAPPDATA, $env:WINDIR)) {
        if ([string]::IsNullOrWhiteSpace($base)) { continue }
        try { $parent = Split-Path -Parent $base } catch { $parent = $null }
        if ($parent) { & $addPath $parent }
    }
    return $forbidden.ToArray()
}

function Assert-NotProtectedDirectory {
    param([string]$Path, [string]$Name)
    foreach ($candidate in @(Get-ProtectedDirectories)) {
        if ($Path -ieq $candidate) {
            throw "No se permite usar la carpeta protegida '$Path' como $Name."
        }
    }
}

# Equivalente a Path::is_absolute() de Rust en Windows: acepta C:\ruta, C:/ruta y UNC \\servidor\recurso.
function Test-AbsoluteWindowsPath {
    param([string]$Value)
    if ([string]::IsNullOrWhiteSpace($Value)) { return $false }
    if ($Value -match '^[A-Za-z]:[\\/]') { return $true }
    if ($Value -match '^\\\\[^\\]+\\[^\\]+') { return $true }
    return $false
}

# Lee data-dir.txt quitando BOM UTF-8 y espacios; devuelve $null si no existe o está vacío.
function Read-DataDirPointer {
    param([string]$Path)
    if ([string]::IsNullOrWhiteSpace($Path)) { return $null }
    if (-not [IO.File]::Exists($Path)) { return $null }
    try {
        $text = [IO.File]::ReadAllText($Path, (New-Object System.Text.UTF8Encoding($false)))
    } catch {
        return $null
    }
    if ($null -eq $text) { return $null }
    $text = $text.TrimStart([char]0xFEFF).Trim()
    if ([string]::IsNullOrWhiteSpace($text)) { return $null }
    return $text
}

# Recorre la ruta desde el segmento más específico hasta la raíz (o hasta StopAt) y devuelve el
# primer segmento existente con atributo ReparsePoint (junction/symlink), o $null si no hay.
function Test-ReparsePointInPath {
    param([string]$Path, [string]$StopAt = "")
    if ([string]::IsNullOrWhiteSpace($Path)) { return $null }
    try { $current = [IO.Path]::GetFullPath($Path) } catch { return $null }
    $stopNormalized = $null
    if (-not [string]::IsNullOrWhiteSpace($StopAt)) {
        try {
            $stopNormalized = [IO.Path]::GetFullPath($StopAt).TrimEnd([char]'\')
            if ($stopNormalized.Length -eq 2 -and $stopNormalized[1] -eq ':') { $stopNormalized = $stopNormalized + '\' }
        } catch {
            $stopNormalized = $null
        }
    }
    $guard = 0
    while (-not [string]::IsNullOrWhiteSpace($current) -and $guard -lt 512) {
        $guard++
        $check = $current
        if (-not ($check.Length -eq 3 -and $check[1] -eq ':' -and $check[2] -eq '\')) {
            $check = $check.TrimEnd([char]'\')
            if ($check.Length -eq 2 -and $check[1] -eq ':') { $check = $check + '\' }
        }
        if ([string]::IsNullOrWhiteSpace($check)) { break }
        try {
            $attributes = [IO.File]::GetAttributes($check)
            if (($attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
                return $check
            }
        } catch {
            # El segmento todavía no existe: se continúa con el ancestro.
        }
        if ($null -ne $stopNormalized -and $check -ieq $stopNormalized) { break }
        $root = $null
        try { $root = [IO.Path]::GetPathRoot($check) } catch { $root = $null }
        if (-not [string]::IsNullOrWhiteSpace($root)) {
            $rootTrim = $root.TrimEnd([char]'\')
            if ($rootTrim.Length -eq 0 -or ($rootTrim.Length -eq 2 -and $rootTrim[1] -eq ':')) {
                $rootTrim = $rootTrim + '\'
            }
            if ($check -ieq $root -or $check -ieq $rootTrim) { break }
        }
        $parent = $null
        try { $parent = [IO.Path]::GetDirectoryName($check) } catch { $parent = $null }
        if ([string]::IsNullOrWhiteSpace($parent)) { break }
        if ($parent -ieq $check) { break }
        $current = $parent
    }
    return $null
}

function Assert-NoReparsePointsInPath {
    param([string]$Path, [string]$Name)
    $reparseSegment = Test-ReparsePointInPath -Path $Path
    if ($null -ne $reparseSegment) {
        throw "No se permite usar '$Path' como ${Name}: '$reparseSegment' es un punto de reanálisis (ReparsePoint: junction o symlink)."
    }
}

function Stop-SpotliteProcesses {
    $taskkill = Join-Path $env:SystemRoot "System32\taskkill.exe"
    foreach ($procName in @("spotlite", "spotlite-cli")) {
        $procs = @(Get-Process -Name $procName -ErrorAction SilentlyContinue)
        if ($procs.Count -eq 0) {
            Write-Host "  No hay instancias activas de $procName."
            continue
        }
        $ids = @($procs | ForEach-Object { $_.Id })
        $idList = ($ids | ForEach-Object { [string]$_ }) -join ", "
        Write-Stage "Cerrando instancia activa de Spotlite (PID: $idList)..."
        foreach ($processId in $ids) {
            if (Test-Path -LiteralPath $taskkill -PathType Leaf) {
                $tk = Start-Process -FilePath $taskkill -ArgumentList ("/PID $processId /T /F") -WindowStyle Hidden -PassThru -ErrorAction SilentlyContinue
                if ($null -ne $tk) {
                    try { [void]$tk.WaitForExit(5000) } catch { }
                    try { $tk.Dispose() } catch { }
                }
            }
            $still = Get-Process -Id $processId -ErrorAction SilentlyContinue
            if ($null -ne $still) {
                $still | Stop-Process -Force -ErrorAction SilentlyContinue
            }
        }
        Wait-Process -Id $ids -Timeout 10 -ErrorAction SilentlyContinue
        $alive = @(Get-Process -Name $procName -ErrorAction SilentlyContinue)
        if ($alive.Count -gt 0) {
            $aliveIds = @($alive | ForEach-Object { $_.Id }) -join ", "
            throw "No se pudo cerrar '$procName' (PID: $aliveIds). Si Spotlite se inició como administrador, ciérralo manualmente o ejecuta este asistente como administrador."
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
            Write-Host "  (no había tarea registrada)"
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

    # Fallback solo si los cmdlets ScheduledTasks no están disponibles.
    $queryOutput = & schtasks.exe /Query /TN $Name 2>&1
    if ($LASTEXITCODE -ne 0) {
        Write-Host "  (no había tarea registrada)"
        return
    }
    $deleteOutput = & schtasks.exe /Delete /TN $Name /F 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "schtasks.exe /Delete falló para '$Name' (código $LASTEXITCODE): $($deleteOutput -join ' ')"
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

# Raíces permitidas para borrar accesos directos listados en shortcuts.txt.
# Solo para pruebas en sandbox: si SPOTLITE_TEST_SHORTCUT_ROOTS está definida (lista separada
# por ';'), se usan esas raíces en lugar de las carpetas reales del menú/escritorio.
function Get-AllowedShortcutRoots {
    $roots = @()
    $overrideDefined = Test-Path -LiteralPath "Env:\SPOTLITE_TEST_SHORTCUT_ROOTS"
    $override = $env:SPOTLITE_TEST_SHORTCUT_ROOTS
    if ($overrideDefined) {
        $roots = @($override -split ';' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    } else {
        foreach ($folder in @("Programs", "CommonPrograms", "Desktop", "CommonDesktopDirectory")) {
            try { $path = [Environment]::GetFolderPath($folder) } catch { $path = $null }
            if (-not [string]::IsNullOrWhiteSpace($path)) { $roots += $path }
        }
    }
    $normalized = New-Object System.Collections.Generic.List[string]
    foreach ($root in $roots) {
        if ([string]::IsNullOrWhiteSpace($root)) { continue }
        try { $full = [IO.Path]::GetFullPath($root).TrimEnd([char]'\') } catch { continue }
        if (-not [string]::IsNullOrWhiteSpace($full)) { $normalized.Add($full) }
    }
    return $normalized.ToArray()
}

function Test-PathStrictlyInsideDirectory {
    param([string]$Path, [string]$Directory)
    if ([string]::IsNullOrWhiteSpace($Path) -or [string]::IsNullOrWhiteSpace($Directory)) { return $false }
    try {
        $candidate = [IO.Path]::GetFullPath($Path).TrimEnd([char]'\')
        $baseFull = [IO.Path]::GetFullPath($Directory).TrimEnd([char]'\')
    } catch {
        return $false
    }
    if ([string]::IsNullOrWhiteSpace($candidate) -or [string]::IsNullOrWhiteSpace($baseFull)) { return $false }
    return $candidate.StartsWith($baseFull + "\", [StringComparison]::OrdinalIgnoreCase)
}

function Remove-OwnedShortcuts {
    param([string]$ShortcutListPath, [string]$InstallDirectory)
    if (-not (Test-Path -LiteralPath $ShortcutListPath -PathType Leaf)) { return }
    $allowedRoots = @(Get-AllowedShortcutRoots)
    $expectedTarget = [IO.Path]::GetFullPath((Join-Path $InstallDirectory "spotlite.exe")).TrimEnd([char]'\')
    $failedLinks = New-Object System.Collections.Generic.List[string]
    foreach ($line in @([IO.File]::ReadAllLines($ShortcutListPath))) {
        $link = ([string]$line).Trim()
        if ([string]::IsNullOrWhiteSpace($link)) { continue }
        if (-not $link.EndsWith(".lnk", [StringComparison]::OrdinalIgnoreCase)) { continue }
        try {
            $linkFull = [IO.Path]::GetFullPath($link)
        } catch {
            Write-Warning "Se omite el acceso directo con ruta inválida '$link': $($_.Exception.Message)"
            continue
        }
        if (-not (Test-Path -LiteralPath $linkFull -PathType Leaf)) { continue }
        $matchedRoot = $null
        foreach ($root in $allowedRoots) {
            if (Test-PathStrictlyInsideDirectory -Path $linkFull -Directory $root) {
                $matchedRoot = $root
                break
            }
        }
        if ($null -eq $matchedRoot) {
            Write-Warning "No se borra el acceso directo '$linkFull': está fuera de las carpetas permitidas."
            continue
        }
        # D1/N2: ni el .lnk ni sus ancestros hasta la raíz permitida pueden ser ReparsePoint.
        $reparseSegment = Test-ReparsePointInPath -Path $linkFull -StopAt $matchedRoot
        if ($null -ne $reparseSegment) {
            Write-Warning "No se borra el acceso directo '$linkFull': '$reparseSegment' es un punto de reanálisis (ReparsePoint: junction o symlink)."
            continue
        }
        $target = ""
        $wshell = $null
        $shortcut = $null
        $targetReadOk = $true
        try {
            $wshell = New-Object -ComObject WScript.Shell
            $shortcut = $wshell.CreateShortcut($linkFull)
            $target = [string]$shortcut.TargetPath
        } catch {
            Write-Warning "No se pudo leer el destino del acceso directo '$linkFull': $($_.Exception.Message)"
            $target = ""
            $targetReadOk = $false
            # No se pudo verificar ni borrar (por ejemplo, bloqueado): conservar en shortcuts.txt.
            $failedLinks.Add($linkFull)
        } finally {
            if ($null -ne $shortcut) {
                try { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shortcut) } catch { }
            }
            if ($null -ne $wshell) {
                try { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($wshell) } catch { }
            }
        }
        if (-not $targetReadOk) { continue }
        if ([string]::IsNullOrWhiteSpace($target)) {
            Write-Warning "No se pudo verificar el destino del acceso directo '$linkFull' (vacío o no legible); se conserva en shortcuts.txt."
            $failedLinks.Add($linkFull)
            continue
        }
        $matchesSpotlite = $false
        $cleanTarget = $target.Trim().Trim('"')
        try {
            $targetFull = [IO.Path]::GetFullPath($cleanTarget).TrimEnd([char]'\')
            $matchesSpotlite = ($targetFull -ieq $expectedTarget)
        } catch {
            $matchesSpotlite = $false
        }
        if (-not $matchesSpotlite) {
            Write-Warning "No se borra el acceso directo '$linkFull': su destino '$target' no es '$expectedTarget'."
            continue
        }
        try {
            Remove-Item -LiteralPath $linkFull -Force -ErrorAction Stop
            Write-Host "  Acceso directo eliminado: $linkFull"
        } catch {
            Write-Warning "No se pudo borrar el acceso directo $linkFull : $($_.Exception.Message)"
            $failedLinks.Add($linkFull)
        }
    }
    # D6: si un .lnk propio legítimo no se pudo borrar, conservarlo en shortcuts.txt y fallar.
    if ($failedLinks.Count -gt 0) {
        Write-LinesFileAtomic -Path $ShortcutListPath -Lines $failedLinks.ToArray()
        throw "No se pudieron borrar $($failedLinks.Count) acceso(s) directo(s); se conservan en $ShortcutListPath para reintentar."
    }
}

function Clear-SpotliteData {
    param(
        [string]$DataDirectory,
        [string]$DefaultDataDirectory = "",
        [string]$PointerPath = ""
    )
    $dataExists = Test-Path -LiteralPath $DataDirectory -PathType Container
    if (-not $dataExists) {
        Write-Host "  No había datos en $DataDirectory."
    } else {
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
    }

    # La purga de artefactos terminó sin excepción: recién ahora se borra el puntero.
    if (-not [string]::IsNullOrWhiteSpace($PointerPath) -and (Test-Path -LiteralPath $PointerPath -PathType Leaf)) {
        try {
            Remove-Item -LiteralPath $PointerPath -Force -ErrorAction Stop
            Write-Host "  Eliminado $PointerPath"
        } catch {
            throw "No se pudo borrar $PointerPath : $($_.Exception.Message)"
        }
    }

    if ($dataExists) {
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

    if (-not [string]::IsNullOrWhiteSpace($DefaultDataDirectory) -and $DefaultDataDirectory -ine $DataDirectory) {
        if (Test-Path -LiteralPath $DefaultDataDirectory -PathType Container) {
            $defaultRemaining = @(Get-ChildItem -LiteralPath $DefaultDataDirectory -Force -ErrorAction Stop)
            if ($defaultRemaining.Count -eq 0) {
                try {
                    Remove-Item -LiteralPath $DefaultDataDirectory -Force -ErrorAction Stop
                    Write-Host "  Carpeta $DefaultDataDirectory eliminada."
                } catch {
                    Write-Warning "No se pudo eliminar $DefaultDataDirectory : $($_.Exception.Message)"
                }
            } else {
                Write-Warning "Se conservan $($defaultRemaining.Count) archivo(s)/carpeta(s) ajenos en $DefaultDataDirectory; no se borró la carpeta."
            }
        }
    }
}

# Validación previa: sin efectos secundarios antes de rechazar rutas peligrosas.
$installFull = Get-CanonicalDirectory -Path $InstallDir -Name "InstallDir"
Assert-NotProtectedDirectory -Path $installFull -Name "InstallDir"
Assert-NoReparsePointsInPath -Path $installFull -Name "InstallDir"

$dataFull = $null
$defaultDataDir = $null
$pointerPath = $null
if ($PurgeData) {
    if ([string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        throw "-PurgeData requiere la variable de entorno LOCALAPPDATA definida."
    }
    $localRaw = [IO.Path]::GetFullPath($env:LOCALAPPDATA)
    $defaultDataDir = [IO.Path]::GetFullPath((Join-Path $localRaw "spotlite")).TrimEnd([char]'\')
    $pointerPath = Join-Path $defaultDataDir "data-dir.txt"
    $dataCandidate = $defaultDataDir
    # D7: solo se acepta una ruta absoluta real (con unidad o UNC), ignorando BOM.
    $pointerText = Read-DataDirPointer -Path $pointerPath
    if ($null -ne $pointerText -and (Test-AbsoluteWindowsPath -Value $pointerText)) {
        $dataCandidate = $pointerText
    }
    $dataFull = Get-CanonicalDirectory -Path $dataCandidate -Name "DataDir"
    Assert-NotProtectedDirectory -Path $dataFull -Name "DataDir"
    Assert-NoReparsePointsInPath -Path $dataFull -Name "DataDir"
}

$ownFiles = @(
    "spotlite.exe",
    "spotlite-cli.exe",
    "shortcuts.txt",
    "spotlite.exe.bak",
    "spotlite-cli.exe.bak",
    "spotlite.exe.new",
    "spotlite-cli.exe.new",
    "uninstaller-wizard.ps1",
    "spotlite.png"
)
if (-not $KeepSelfCmd) {
    $ownFiles += "Desinstalar Spotlite.cmd"
}
# uninstall.ps1 va al final para seguir disponible para reintentar si algo está bloqueado.
$ownFiles += "uninstall.ps1"

if ($SkipTask) {
    Write-Host "[1/3] Tarea programada omitida (-SkipTask)."
    Write-Stage "Tarea programada omitida (-SkipTask)."
} else {
    Write-Host "[1/3] Quitando tarea programada '$TaskName'..."
    Write-Stage "Quitando tarea programada '$TaskName'..."
    Remove-SpotliteTask -Name $TaskName
}
Write-Stage "Cerrando procesos activos de Spotlite..."
Write-Host "[2/3] Cerrando procesos spotlite y spotlite-cli..."
Stop-SpotliteProcesses

Write-Host "[3/3] Borrando binarios propios en $installFull..."
Write-Stage "Eliminando accesos directos registrados..."
if (Test-Path -LiteralPath $installFull -PathType Container) {
    $shortcutList = Join-Path $installFull "shortcuts.txt"
    Remove-OwnedShortcuts -ShortcutListPath $shortcutList -InstallDirectory $installFull
    Write-Stage "Borrando binarios y archivos propios..."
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
            Write-Warning "No se pudo eliminar $installFull (puede estar en uso por el shell invocador): $($_.Exception.Message). El wrapper intentará rmdir si queda vacía."
        }
    } elseif ($KeepSelfCmd -and $remaining.Count -eq 1 -and $remaining[0].Name -ieq "Desinstalar Spotlite.cmd") {
        Write-Host "  Se conserva 'Desinstalar Spotlite.cmd' para que lo elimine el wrapper."
    } else {
        Write-Warning "Se conservan $($remaining.Count) archivo(s) ajeno(s) en $installFull; no se borró la carpeta."
    }
} else {
    Write-Host "  La carpeta $installFull no existe; nada que borrar."
}

if ($PurgeData) {
    Write-Host "Borrando datos en $dataFull..."
    Write-Stage "Borrando datos de usuario, índice y preferencias..."
    Clear-SpotliteData -DataDirectory $dataFull -DefaultDataDirectory $defaultDataDir -PointerPath $pointerPath
}

Write-Host "Listo."
Write-Stage "Desinstalación completada."
