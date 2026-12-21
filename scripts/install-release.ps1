#Requires -Version 5.1
<#
.SYNOPSIS
  Instala Spotlite desde un paquete release (sin Rust ni compilación).

.DESCRIPTION
  - Copia spotlite.exe y spotlite-cli.exe junto con uninstall.ps1 y Desinstalar Spotlite.cmd
    a %LOCALAPPDATA%\spotlite\bin (o al -InstallDir indicado). Si los archivos de desinstalación
    no están en -SourceDir, se buscan en la carpeta del script (modo embebido).
  - Guarda datos (índice, frecency, exclusiones, log) en %LOCALAPPDATA%\spotlite o en -DataDir
    (se registra con data-dir.txt para que app y CLI usen la misma ubicación).
  - Escribe exclusions.json según el perfil elegido (balanced, all, custom).
  - Indexa una o varias carpetas + apps del sistema usando el CLI incluido.
  - Registra la tarea programada "Spotlite", accesos directos opcionales y la inicia.

.PARAMETER Roots
  Carpetas a indexar separadas por coma o barra vertical. Default: %USERPROFILE%\Documents.

.PARAMETER InstallDir
  Carpeta destino de los binarios. Default: %LOCALAPPDATA%\spotlite\bin

.PARAMETER SourceDir
  Carpeta que contiene spotlite.exe y spotlite-cli.exe. Default: carpeta del script.

.PARAMETER DataDir
  Carpeta para índice, ajustes e historial. Default: %LOCALAPPDATA%\spotlite.
  Si no se indica explícitamente (-DataDir ni ConfigFile), se respeta data-dir.txt si apunta a
  una ruta absoluta real, segura y no protegida.

.PARAMETER StageLogPath
  Archivo opcional donde se anexan las líneas [STAGE] en UTF-8 sin BOM (con FileShare.ReadWrite).

.PARAMETER ConfigFile
  JSON generado por el asistente (roots, installDir, dataDir, exclusions, options).
  Los arrays roots, extraDirs, extraSuffixes y extraExcludes se conservan como arrays
  (las rutas con comas no se parten). En exclusions se admiten:
    - extraDirs: nombres de carpeta que van siempre a extra_dirs.
    - extraSuffixes: sufijos de archivo que van siempre a extra_suffixes (se normaliza el punto).
    - extraExcludes: lista legada con clasificación determinista por elemento:
        "dir:nombre" | "ext:sufijo" | "carpeta/" | nombres ocultos conocidos (.git, .venv, ...)
        -> extra_dirs; resto que empieza por punto -> extra_suffixes; resto -> extra_dirs.
#>
[CmdletBinding()]
param(
    [string]$Roots = "",
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "spotlite\bin"),
    [string]$SourceDir = $PSScriptRoot,
    [string]$DataDir = "",
    [string]$ExclusionsPreset = "balanced",
    [string]$DisabledCategories = "",
    [string]$ExtraDirs = "",
    [string]$ExtraSuffixes = "",
    [string]$ConfigFile = "",
    [switch]$NoIndex,
    [switch]$NoAutostart,
    [switch]$NoLaunch,
    [switch]$StartMenuShortcut,
    [switch]$DesktopShortcut,
    [string]$StageLogPath = ""
)

$ErrorActionPreference = "Stop"
try {
    [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
} catch { }
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

# Carpetas ocultas conocidas que deben tratarse como directorios (no como sufijos).
$knownHiddenDirNames = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
foreach ($knownName in @(
    ".git", ".svn", ".hg", ".vscode", ".idea", ".cache", ".cargo", ".github", ".vs",
    ".next", ".nuxt", ".venv", ".gradle", ".yarn", ".npm", ".parcel-cache", ".turbo",
    ".vercel", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".svelte-kit", ".output",
    ".pnpm-store"
)) {
    [void]$knownHiddenDirNames.Add($knownName)
}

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
    $maxAttempts = 3
    for ($attempt = 1; $attempt -le $maxAttempts; $attempt++) {
        $stream = $null
        try {
            $stream = New-Object System.IO.FileStream($StageLogPath, [IO.FileMode]::Append, [IO.FileAccess]::Write, [IO.FileShare]::ReadWrite)
            $stream.Write($payload, 0, $payload.Length)
            $stream.Flush()
            return
        } catch {
            if ($attempt -ge $maxAttempts) { return }
            Start-Sleep -Milliseconds 30
        } finally {
            if ($null -ne $stream) {
                try { $stream.Dispose() } catch { }
            }
        }
    }
}

function Write-Stage {
    param([string]$Text)
    [Console]::Out.WriteLine("[STAGE] $Text")
    try { Append-StageLog -Line "[STAGE] $Text" } catch { }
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

function Assert-NoControlChars {
    param([string]$Value, [string]$Context)
    if ($null -eq $Value) { return }
    foreach ($ch in $Value.ToCharArray()) {
        $code = [int]$ch
        if ($code -le 31 -or $code -eq 127) {
            throw "$Context contiene caracteres de control no permitidos."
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

function ConvertTo-ProcessArgument {
    param([AllowNull()][string]$Argument)
    if ($null -eq $Argument) { return '""' }
    if ($Argument.Length -gt 0 -and $Argument -notmatch '[\s"]') { return $Argument }
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.Append('"')
    $backslashes = 0
    foreach ($ch in $Argument.ToCharArray()) {
        if ($ch -eq [char]92) {
            $backslashes++
        } elseif ($ch -eq '"') {
            if ($backslashes -gt 0) { [void]$sb.Append([char]92, $backslashes * 2) }
            [void]$sb.Append([char]92)
            [void]$sb.Append('"')
            $backslashes = 0
        } else {
            if ($backslashes -gt 0) { [void]$sb.Append([char]92, $backslashes); $backslashes = 0 }
            [void]$sb.Append($ch)
        }
    }
    if ($backslashes -gt 0) { [void]$sb.Append([char]92, $backslashes * 2) }
    [void]$sb.Append('"')
    return $sb.ToString()
}

function ConvertFrom-CliProgressLine {
    param([string]$Line)
    $body = $Line -replace '^\s*\[PROGRESS\]\s*', ''
    if ($body -notmatch '^phase=([A-Za-z0-9_-]+)') { return $null }
    $phase = $Matches[1].ToLowerInvariant()
    switch ($phase) {
        "scan" {
            $root = ""; $dirs = "0"; $entries = "0"; $excluded = "0"; $current = ""
            if ($body -match 'root=(.*?)\s+dirs=(\d+)\s+entries=(\d+)\s+excluded=(\d+)\s+current=(.*)$') {
                $root = $Matches[1]; $dirs = $Matches[2]; $entries = $Matches[3]; $excluded = $Matches[4]; $current = $Matches[5]
            }
            $folder = if (-not [string]::IsNullOrWhiteSpace($current)) { $current } else { $root }
            return "Indexando $folder… ($dirs carpetas · $entries archivos)"
        }
        "apps" { return "Indexando apps de Windows…" }
        "write" { return "Guardando índice en disco…" }
        "done" {
            $entries = "0"; $ms = 0
            if ($body -match 'entries=(\d+)') { $entries = $Matches[1] }
            if ($body -match 'ms=(\d+)') { $ms = [int]$Matches[1] }
            $seconds = [math]::Round($ms / 1000.0, 1).ToString("0.0", [System.Globalization.CultureInfo]::InvariantCulture)
            return "Índice listo: $entries entradas en $seconds s."
        }
        default { return $null }
    }
}

function Invoke-IndexWithProgress {
    param([string]$CliPath, [string[]]$Arguments, [string]$ExclusionsPath, [string[]]$Roots)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $CliPath
    $psi.Arguments = (($Arguments | ForEach-Object { ConvertTo-ProcessArgument $_ }) -join " ")
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = New-Object System.Text.UTF8Encoding($false)
    $psi.StandardErrorEncoding = New-Object System.Text.UTF8Encoding($false)
    $proc = [System.Diagnostics.Process]::Start($psi)
    if ($null -eq $proc) { throw "No se pudo iniciar spotlite-cli.exe para indexar." }
    $errTask = $proc.StandardError.ReadToEndAsync()
    $plainLines = New-Object System.Collections.Generic.List[string]
    $lastEmit = [DateTime]::MinValue
    $firstScanEmitted = $false
    $lastScanWritten = ""
    $pendingScan = $null
    try {
        while ($null -ne ($line = $proc.StandardOutput.ReadLine())) {
            if ($line -match '^\s*\[PROGRESS\]') {
                $translated = ConvertFrom-CliProgressLine -Line $line
                if ($null -eq $translated) { continue }
                $isScan = ($line -match 'phase=scan\b')
                if ($isScan) {
                    $now = Get-Date
                    $due = (-not $firstScanEmitted) -or (($now - $lastEmit).TotalMilliseconds -ge 150)
                    if ($due) {
                        if ($translated -ne $lastScanWritten) {
                            Write-Stage $translated
                            $lastScanWritten = $translated
                        }
                        $lastEmit = $now
                        $firstScanEmitted = $true
                        $pendingScan = $null
                    } else {
                        $pendingScan = $translated
                    }
                } else {
                    if ($null -ne $pendingScan -and $pendingScan -ne $lastScanWritten) {
                        Write-Stage $pendingScan
                        $lastScanWritten = $pendingScan
                    }
                    $pendingScan = $null
                    Write-Stage $translated
                }
            } else {
                [void]$plainLines.Add($line)
            }
        }
        if ($null -ne $pendingScan -and $pendingScan -ne $lastScanWritten) {
            Write-Stage $pendingScan
        }
        $proc.WaitForExit()
        $stderrText = ""
        try { $stderrText = $errTask.Result } catch { $stderrText = "" }
        $exitCode = $proc.ExitCode
    } finally {
        try { $proc.Dispose() } catch { }
    }
    if ($exitCode -ne 0) {
        $parts = @()
        if (-not [string]::IsNullOrWhiteSpace($stderrText)) { $parts += $stderrText.Trim() }
        $nonProgress = @($plainLines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
        if ($nonProgress.Count -gt 0) { $parts += ($nonProgress -join [Environment]::NewLine) }
        $detail = if ($parts.Count -gt 0) { $parts -join [Environment]::NewLine } else { "(sin salida de error)" }
        throw "index falló (código $exitCode): $detail"
    }
    if ($plainLines.Count -gt 0) {
        Write-Host (($plainLines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }) -join [Environment]::NewLine)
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

function Split-List {
    param([string]$Value)
    if ([string]::IsNullOrWhiteSpace($Value)) { return @() }
    return @($Value -split '[|,]' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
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

# Raíces permitidas para limpiar accesos directos listados en shortcuts.txt.
# En pruebas en sandbox, SPOTLITE_TEST_SHORTCUT_ROOTS (lista separada por ';') sustituye las raíces reales.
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

function Get-ShortcutTargetPath {
    param([string]$LinkPath)
    $wshell = $null
    $shortcut = $null
    try {
        $wshell = New-Object -ComObject WScript.Shell
        $shortcut = $wshell.CreateShortcut($LinkPath)
        return [string]$shortcut.TargetPath
    } finally {
        if ($null -ne $shortcut) {
            try { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shortcut) } catch { }
        }
        if ($null -ne $wshell) {
            try { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($wshell) } catch { }
        }
    }
}

# J2: lee los .lnk previos de shortcuts.txt y borra solo los propios que ya no se piden.
function Remove-StaleOwnedShortcuts {
    param([string]$ShortcutListPath, [string]$InstallDirectory, [string[]]$KeepPaths)
    if (-not (Test-Path -LiteralPath $ShortcutListPath -PathType Leaf)) { return }
    $allowedRoots = @(Get-AllowedShortcutRoots)
    $expectedTarget = [IO.Path]::GetFullPath((Join-Path $InstallDirectory "spotlite.exe")).TrimEnd([char]'\')
    $keep = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($candidatePath in @($KeepPaths)) {
        if ([string]::IsNullOrWhiteSpace($candidatePath)) { continue }
        try { [void]$keep.Add([IO.Path]::GetFullPath($candidatePath).TrimEnd([char]'\')) } catch { }
    }
    $lines = @()
    try { $lines = @([IO.File]::ReadAllLines($ShortcutListPath)) } catch { $lines = @() }
    foreach ($line in $lines) {
        $link = ([string]$line).Trim()
        if ([string]::IsNullOrWhiteSpace($link)) { continue }
        if (-not $link.EndsWith(".lnk", [StringComparison]::OrdinalIgnoreCase)) { continue }
        $linkFull = $null
        try {
            $linkFull = [IO.Path]::GetFullPath($link).TrimEnd([char]'\')
        } catch {
            Write-Warning "Se omite el acceso directo obsoleto con ruta inválida '$link': $($_.Exception.Message)"
            continue
        }
        if ($keep.Contains($linkFull)) { continue }
        if (-not (Test-Path -LiteralPath $linkFull -PathType Leaf)) { continue }
        $matchedRoot = $null
        foreach ($root in $allowedRoots) {
            if (Test-PathStrictlyInsideDirectory -Path $linkFull -Directory $root) {
                $matchedRoot = $root
                break
            }
        }
        if ($null -eq $matchedRoot) {
            Write-Warning "No se borra el acceso directo obsoleto '$linkFull': está fuera de las carpetas permitidas."
            continue
        }
        $reparseSegment = Test-ReparsePointInPath -Path $linkFull -StopAt $matchedRoot
        if ($null -ne $reparseSegment) {
            Write-Warning "No se borra el acceso directo obsoleto '$linkFull': '$reparseSegment' es un punto de reanálisis (ReparsePoint: junction o symlink)."
            continue
        }
        $target = ""
        try {
            $target = Get-ShortcutTargetPath -LinkPath $linkFull
        } catch {
            Write-Warning "No se pudo leer el destino del acceso directo obsoleto '$linkFull': $($_.Exception.Message)"
            continue
        }
        $matchesSpotlite = $false
        if (-not [string]::IsNullOrWhiteSpace($target)) {
            $cleanTarget = $target.Trim().Trim('"')
            try {
                $targetFull = [IO.Path]::GetFullPath($cleanTarget).TrimEnd([char]'\')
                $matchesSpotlite = ($targetFull -ieq $expectedTarget)
            } catch {
                $matchesSpotlite = $false
            }
        }
        if (-not $matchesSpotlite) {
            Write-Warning "No se borra el acceso directo obsoleto '$linkFull': su destino '$target' no es '$expectedTarget'."
            continue
        }
        try {
            Remove-Item -LiteralPath $linkFull -Force -ErrorAction Stop
            Write-Host "  Acceso directo obsoleto eliminado: $linkFull"
        } catch {
            Write-Warning "No se pudo borrar el acceso directo obsoleto '$linkFull': $($_.Exception.Message)"
        }
    }
}

function Get-LegacyExcludeClassification {
    param([string]$Entry)
    $value = ([string]$Entry).Trim()
    if ($value.Length -eq 0) { return $null }
    if ($value.StartsWith("dir:", [StringComparison]::OrdinalIgnoreCase)) {
        return @{ Kind = "dir"; Value = $value.Substring(4).Trim() }
    }
    if ($value.StartsWith("ext:", [StringComparison]::OrdinalIgnoreCase)) {
        return @{ Kind = "suffix"; Value = $value.Substring(4).Trim() }
    }
    if ($value.EndsWith("/") -or $value.EndsWith("\")) {
        $trimmed = $value.TrimEnd([char[]]@([char]'/', [char]'\'))
        return @{ Kind = "dir"; Value = $trimmed }
    }
    if ($knownHiddenDirNames.Contains($value)) {
        return @{ Kind = "dir"; Value = $value }
    }
    if ($value.StartsWith(".")) {
        return @{ Kind = "suffix"; Value = $value }
    }
    return @{ Kind = "dir"; Value = $value }
}

function Get-NormalizedExclusionList {
    param([string[]]$Entries, [string]$Field, [bool]$NormalizeSuffix)
    $result = New-Object System.Collections.Generic.List[string]
    if ($null -eq $Entries) { return $result.ToArray() }
    $rawList = @($Entries | Where-Object { $null -ne $_ })
    if ($rawList.Count -gt 512) {
        throw "Demasiadas entradas en '$Field': $($rawList.Count) (máximo 512)."
    }
    $seen = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($raw in $rawList) {
        $rawText = [string]$raw
        Assert-NoControlChars -Value $rawText -Context "La entrada de exclusión '$Field'"
        $value = $rawText.Trim()
        if ($value.Length -eq 0) { continue }
        if ($NormalizeSuffix -and -not $value.StartsWith(".")) {
            $value = "." + $value
        }
        if ($value.Length -gt 256) {
            throw "La entrada de exclusión '$Field' es demasiado larga ($($value.Length) caracteres, máximo 256): $value"
        }
        if ($seen.Add($value)) {
            $result.Add($value)
        }
    }
    return $result.ToArray()
}

# Cargar configuración del asistente (si existe); los parámetros explícitos siguen funcionando.
# Los arrays del JSON se conservan como [string[]]; nunca se aplanan ni se pasan por Split-List.
$config = $null
$rootItems = $null
$extraDirItems = $null
$extraSuffixItems = $null
$legacyExcludeItems = [string[]]@()
$disabledCategoryItems = $null
$configDataDirProvided = $false

if (-not [string]::IsNullOrWhiteSpace($ConfigFile)) {
    if (-not (Test-Path -LiteralPath $ConfigFile -PathType Leaf)) {
        throw "No se encontró el archivo de configuración: $ConfigFile"
    }
    $config = Get-Content -LiteralPath $ConfigFile -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($config.PSObject.Properties.Name -contains "installDir" -and $config.installDir) { $InstallDir = [string]$config.installDir }
    if ($config.PSObject.Properties.Name -contains "dataDir") {
        if ($null -ne $config.dataDir) {
            $configDataDirRaw = [string]$config.dataDir
            if ([string]::IsNullOrWhiteSpace($configDataDirRaw)) {
                throw "El parámetro DataDir no puede estar vacío."
            }
            $DataDir = $configDataDirRaw
            $configDataDirProvided = $true
        }
    }
    if ($config.PSObject.Properties.Name -contains "roots" -and $null -ne $config.roots) {
        $rootItems = [string[]]@($config.roots | ForEach-Object { if ($null -ne $_) { [string]$_ } })
    }
    if ($config.PSObject.Properties.Name -contains "options" -and $config.options) {
        $opt = $config.options
        if ($opt.PSObject.Properties.Name -contains "autostart") { $NoAutostart = -not [bool]$opt.autostart }
        if ($opt.PSObject.Properties.Name -contains "launch") { $NoLaunch = -not [bool]$opt.launch }
        if ($opt.PSObject.Properties.Name -contains "startMenu") { $StartMenuShortcut = [bool]$opt.startMenu }
        if ($opt.PSObject.Properties.Name -contains "desktop") { $DesktopShortcut = [bool]$opt.desktop }
    }
    if ($config.PSObject.Properties.Name -contains "exclusions" -and $config.exclusions) {
        $ex = $config.exclusions
        if ($ex.PSObject.Properties.Name -contains "mode" -and $ex.mode) { $ExclusionsPreset = [string]$ex.mode }
        if ($ex.PSObject.Properties.Name -contains "custom" -and $ex.custom) {
            $disabled = @()
            foreach ($cat in @("build", "deps", "temp", "bins")) {
                $matches = @($ex.custom.PSObject.Properties | Where-Object { $_.Name -ieq $cat })
                if ($matches.Count -gt 0) {
                    if (-not [bool]$matches[0].Value) { $disabled += $cat }
                }
            }
            $disabledCategoryItems = [string[]]@($disabled)
        }
        if ($ex.PSObject.Properties.Name -contains "extraDirs" -and $null -ne $ex.extraDirs) {
            $extraDirItems = [string[]]@($ex.extraDirs | ForEach-Object { if ($null -ne $_) { [string]$_ } })
        }
        if ($ex.PSObject.Properties.Name -contains "extraSuffixes" -and $null -ne $ex.extraSuffixes) {
            $extraSuffixItems = [string[]]@($ex.extraSuffixes | ForEach-Object { if ($null -ne $_) { [string]$_ } })
        }
        if ($ex.PSObject.Properties.Name -contains "extraExcludes" -and $null -ne $ex.extraExcludes) {
            $legacyExcludeItems = [string[]]@($ex.extraExcludes | ForEach-Object { if ($null -ne $_) { [string]$_ } })
        }
    }
}

if ([string]::IsNullOrWhiteSpace($SourceDir)) { $SourceDir = $PSScriptRoot }
if ([string]::IsNullOrWhiteSpace($SourceDir)) { throw "No se indicó el directorio de origen (-SourceDir)." }

$sourceFull = [IO.Path]::GetFullPath($SourceDir).TrimEnd([char]'\')
$installFull = Get-CanonicalDirectory -Path $InstallDir -Name "InstallDir"
Assert-NotProtectedDirectory -Path $installFull -Name "InstallDir"
Assert-NoReparsePointsInPath -Path $installFull -Name "InstallDir"

if ([string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
    throw "La variable LOCALAPPDATA es obligatoria para instalar Spotlite."
}
$localFull = [IO.Path]::GetFullPath($env:LOCALAPPDATA).TrimEnd([char]'\')
$defaultData = [IO.Path]::GetFullPath((Join-Path $localFull "spotlite")).TrimEnd([char]'\')
$pointerPath = Join-Path $defaultData "data-dir.txt"

$dataDirExplicit = ($PSBoundParameters.ContainsKey("DataDir") -or $configDataDirProvided)
if ($dataDirExplicit -and [string]::IsNullOrWhiteSpace($DataDir)) {
    throw "El parámetro DataDir no puede estar vacío."
}

$pointerMode = "keep"
if ($dataDirExplicit) {
    $effectiveDataDir = $DataDir
} else {
    # J1: sin -DataDir explícito se respeta data-dir.txt si apunta a una ruta segura.
    $pointerExists = [IO.File]::Exists($pointerPath)
    $pointerText = Read-DataDirPointer -Path $pointerPath
    $resolvedFromPointer = $null
    if ($null -ne $pointerText -and (Test-AbsoluteWindowsPath -Value $pointerText)) {
        try {
            $pointerFull = Get-CanonicalDirectory -Path $pointerText -Name "DataDir"
            Assert-NotProtectedDirectory -Path $pointerFull -Name "DataDir"
            if ($pointerFull -ieq $installFull) {
                throw "DataDir no puede ser igual a InstallDir: $pointerFull"
            }
            if ($null -eq (Test-ReparsePointInPath -Path $pointerFull)) {
                $resolvedFromPointer = $pointerFull
            }
        } catch {
            $resolvedFromPointer = $null
        }
    }
    if ($null -ne $resolvedFromPointer) {
        $effectiveDataDir = $resolvedFromPointer
        $pointerMode = "keep"
    } else {
        $effectiveDataDir = $defaultData
        if ($pointerExists) { $pointerMode = "remove" } else { $pointerMode = "keep" }
    }
}

$dataFull = Get-CanonicalDirectory -Path $effectiveDataDir -Name "DataDir"
Assert-NotProtectedDirectory -Path $dataFull -Name "DataDir"
if ($dataFull -ieq $installFull) {
    throw "DataDir no puede ser igual a InstallDir: $dataFull"
}
Assert-NoReparsePointsInPath -Path $dataFull -Name "DataDir"

if ($dataDirExplicit) {
    if ($dataFull -ieq $defaultData) { $pointerMode = "remove" } else { $pointerMode = "write" }
}

$appSource = Join-Path $sourceFull "spotlite.exe"
$cliSource = Join-Path $sourceFull "spotlite-cli.exe"
if (-not (Test-Path -LiteralPath $appSource -PathType Leaf)) { throw "No se encontró spotlite.exe en $sourceFull" }
if (-not (Test-Path -LiteralPath $cliSource -PathType Leaf)) { throw "No se encontró spotlite-cli.exe en $sourceFull" }

if ($null -eq $rootItems) {
    $rootItems = [string[]]@(Split-List $Roots)
}
$rootList = @($rootItems | ForEach-Object { if ($null -ne $_) { ([string]$_).Trim() } } | Where-Object { $_ })
if ($rootList.Count -eq 0) { $rootList = @(Join-Path $env:USERPROFILE "Documents") }
$normalizedRoots = New-Object System.Collections.Generic.List[string]
$seenRoots = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
foreach ($root in $rootList) {
    $fullRoot = [IO.Path]::GetFullPath($root).TrimEnd([char]'\')
    if (-not (Test-Path -LiteralPath $fullRoot -PathType Container)) {
        throw "La carpeta a indexar no existe: $root"
    }
    if ($seenRoots.Add($fullRoot)) {
        $normalizedRoots.Add($fullRoot)
    }
}
$rootList = @($normalizedRoots)

# Validar y normalizar exclusiones extra antes de tocar procesos o archivos.
$rawExtraDirs = New-Object System.Collections.Generic.List[string]
if ($null -ne $extraDirItems) {
    foreach ($item in $extraDirItems) { $rawExtraDirs.Add([string]$item) }
} else {
    Assert-NoControlChars -Value $ExtraDirs -Context "El parámetro -ExtraDirs"
    foreach ($item in @(Split-List $ExtraDirs)) { $rawExtraDirs.Add([string]$item) }
}
$rawExtraSuffixes = New-Object System.Collections.Generic.List[string]
if ($null -ne $extraSuffixItems) {
    foreach ($item in $extraSuffixItems) { $rawExtraSuffixes.Add([string]$item) }
} else {
    Assert-NoControlChars -Value $ExtraSuffixes -Context "El parámetro -ExtraSuffixes"
    foreach ($item in @(Split-List $ExtraSuffixes)) { $rawExtraSuffixes.Add([string]$item) }
}
foreach ($legacyEntry in $legacyExcludeItems) {
    if ($null -eq $legacyEntry) { continue }
    Assert-NoControlChars -Value ([string]$legacyEntry) -Context "La entrada de exclusión 'extraExcludes'"
    $classification = Get-LegacyExcludeClassification -Entry ([string]$legacyEntry)
    if ($null -eq $classification) { continue }
    if ([string]::IsNullOrWhiteSpace([string]$classification.Value)) { continue }
    if ($classification.Kind -eq "suffix") {
        $rawExtraSuffixes.Add([string]$classification.Value)
    } else {
        $rawExtraDirs.Add([string]$classification.Value)
    }
}
$extraDirList = @(Get-NormalizedExclusionList -Entries $rawExtraDirs.ToArray() -Field "extra_dirs" -NormalizeSuffix $false)
$extraSuffixList = @(Get-NormalizedExclusionList -Entries $rawExtraSuffixes.ToArray() -Field "extra_suffixes" -NormalizeSuffix $true)
if ($extraDirList.Count -gt 512) { throw "Demasiadas entradas en 'extra_dirs': $($extraDirList.Count) (máximo 512)." }
if ($extraSuffixList.Count -gt 512) { throw "Demasiadas entradas en 'extra_suffixes': $($extraSuffixList.Count) (máximo 512)." }

$preset = if ([string]::IsNullOrWhiteSpace($ExclusionsPreset)) { "balanced" } else { $ExclusionsPreset.Trim().ToLowerInvariant() }
if ($preset -notin @("balanced", "all", "custom")) { throw "Perfil de exclusiones inválido: $ExclusionsPreset" }
$disabledList = @()
if ($preset -eq "all") {
    $disabledList = @("build", "deps", "temp", "bins")
} elseif ($preset -eq "custom") {
    $disabledSource = @()
    if ($null -ne $disabledCategoryItems) {
        $disabledSource = @($disabledCategoryItems)
    } else {
        $disabledSource = @(Split-List $DisabledCategories)
    }
    foreach ($catRaw in $disabledSource) {
        $cat = ([string]$catRaw).Trim().ToLowerInvariant()
        if ($cat.Length -eq 0) { continue }
        if ($cat -notin @("build", "deps", "temp", "bins")) { throw "Categoría de exclusión inválida: $cat" }
        if ($disabledList -notcontains $cat) { $disabledList += $cat }
    }
}
$exclusionsPath = Join-Path $dataFull "exclusions.json"
$exclusionsObject = [ordered]@{
    version = 1
    disabled = @($disabledList)
    extra_dirs = @($extraDirList)
    extra_suffixes = @($extraSuffixList)
}
$exclusionsJson = $exclusionsObject | ConvertTo-Json -Depth 4

Write-Stage "Deteniendo instancia previa de Spotlite (si existe)..."
Stop-SpotliteProcesses

Write-Stage "Copiando binarios a $installFull..."
[void][IO.Directory]::CreateDirectory($installFull)
if ($sourceFull -ine $installFull) {
    Copy-WithRetry -SourcePath $appSource -DestinationPath (Join-Path $installFull "spotlite.exe")
    Copy-WithRetry -SourcePath $cliSource -DestinationPath (Join-Path $installFull "spotlite-cli.exe")
}
foreach ($extraName in @("uninstall.ps1", "Desinstalar Spotlite.cmd", "uninstaller-wizard.ps1", "spotlite.png")) {
    $isRequired = @("uninstall.ps1", "Desinstalar Spotlite.cmd") -contains $extraName
    $candidates = New-Object System.Collections.Generic.List[string]
    $fromSource = Join-Path $sourceFull $extraName
    $candidates.Add($fromSource)
    if (-not [string]::IsNullOrWhiteSpace($PSScriptRoot)) {
        $candidates.Add((Join-Path $PSScriptRoot $extraName))
        if ($extraName -ieq "spotlite.png") {
            $candidates.Add((Join-Path (Split-Path -Parent $PSScriptRoot) "assets\spotlite.png"))
        }
    }
    $chosenSource = $null
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $chosenSource = $candidate
            break
        }
    }
    if ($null -eq $chosenSource) {
        if ($isRequired) {
            $scriptDirText = if ([string]::IsNullOrWhiteSpace($PSScriptRoot)) { "(carpeta del script vacía)" } else { $PSScriptRoot }
            throw "No se encontró '$extraName' ni en $sourceFull ni en $scriptDirText; el instalador no puede quedar sin desinstalador."
        }
        Write-Warning "No se encontró '$extraName' para copiar; el asistente de desinstalación o el logo pueden faltar."
        continue
    }
    $chosenFull = [IO.Path]::GetFullPath($chosenSource)
    $extraDestination = Join-Path $installFull $extraName
    $extraDestinationFull = [IO.Path]::GetFullPath($extraDestination)
    if ($chosenFull -ine $extraDestinationFull) {
        Copy-WithRetry -SourcePath $chosenFull -DestinationPath $extraDestinationFull
    }
    if (-not (Test-Path -LiteralPath $extraDestinationFull -PathType Leaf)) {
        if ($isRequired) {
            throw "No se pudo copiar '$extraName' a $installFull; el instalador no puede quedar sin desinstalador."
        }
        Write-Warning "No se pudo copiar '$extraName' a $installFull."
    }
}

Write-Stage "Guardando datos y preferencias en $dataFull..."
[void][IO.Directory]::CreateDirectory($dataFull)
[void][IO.Directory]::CreateDirectory($defaultData)
Write-TextFileAtomic -Path $exclusionsPath -Content $exclusionsJson
if ($pointerMode -eq "remove") {
    if (Test-Path -LiteralPath $pointerPath -PathType Leaf) {
        Remove-Item -LiteralPath $pointerPath -Force -ErrorAction SilentlyContinue
    }
} elseif ($pointerMode -eq "write") {
    Write-TextFileAtomic -Path $pointerPath -Content $dataFull
}

if (-not $NoIndex) {
    Write-Stage "Creando el índice de búsqueda..."
    $cli = Join-Path $installFull "spotlite-cli.exe"
    $cliArgs = @("index") + @($rootList) + @("--with-apps", "--exclusions", $exclusionsPath, "--progress")
    Invoke-IndexWithProgress -CliPath $cli -Arguments $cliArgs -ExclusionsPath $exclusionsPath -Roots $rootList
} else {
    Write-Stage "Indexado omitido (-NoIndex). Usa Ajustes > Reindexar ahora al abrir la app."
}

if (-not $NoAutostart) {
    Write-Stage "Registrando inicio automático..."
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
    Write-Stage "Inicio automático omitido (-NoAutostart)."
}

function New-SpotliteShortcut {
    param([string]$LinkPath, [string]$TargetPath, [string]$WorkingDirectory)
    $parent = Split-Path -Parent $LinkPath
    if ($parent -and -not [IO.Directory]::Exists($parent)) { [void][IO.Directory]::CreateDirectory($parent) }
    $shell = New-Object -ComObject WScript.Shell
    try {
        $shortcut = $shell.CreateShortcut($LinkPath)
        $shortcut.TargetPath = $TargetPath
        $shortcut.WorkingDirectory = $WorkingDirectory
        $shortcut.Description = "Spotlite - búsqueda instantánea (Alt+Space)"
        $shortcut.Save()
    } finally {
        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($shell)
    }
}

$exePath = Join-Path $installFull "spotlite.exe"
$shortcutPaths = New-Object System.Collections.Generic.List[string]
$testShortcutRoots = @()
if (Test-Path -LiteralPath "Env:\SPOTLITE_TEST_SHORTCUT_ROOTS") {
    $testShortcutRoots = @($env:SPOTLITE_TEST_SHORTCUT_ROOTS -split ';' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
}
if ($StartMenuShortcut) {
    Write-Stage "Creando acceso directo en Inicio..."
    if ($testShortcutRoots.Count -gt 0) {
        $startMenuDir = Join-Path ([IO.Path]::GetFullPath($testShortcutRoots[0]).TrimEnd([char]92)) "Spotlite"
    } else {
        $startMenuDir = Join-Path ([Environment]::GetFolderPath("Programs")) "Spotlite"
    }
    if ($startMenuDir) {
        $link = Join-Path $startMenuDir "Spotlite.lnk"
        New-SpotliteShortcut -LinkPath $link -TargetPath $exePath -WorkingDirectory $installFull
        $shortcutPaths.Add($link)
    }
}
if ($DesktopShortcut) {
    Write-Stage "Creando acceso directo en el Escritorio..."
    if ($testShortcutRoots.Count -gt 0) {
        $desktopRoot = if ($testShortcutRoots.Count -gt 1) { $testShortcutRoots[1] } else { $testShortcutRoots[0] }
        $desktop = [IO.Path]::GetFullPath($desktopRoot).TrimEnd([char]92)
    } else {
        $desktop = [Environment]::GetFolderPath("Desktop")
    }
    if ($desktop) {
        $link = Join-Path $desktop "Spotlite.lnk"
        New-SpotliteShortcut -LinkPath $link -TargetPath $exePath -WorkingDirectory $installFull
        $shortcutPaths.Add($link)
    }
}
$shortcutListPath = Join-Path $installFull "shortcuts.txt"
# J2: antes de sobrescribir/borrar shortcuts.txt, retirar los .lnk propios que ya no se piden.
Remove-StaleOwnedShortcuts -ShortcutListPath $shortcutListPath -InstallDirectory $installFull -KeepPaths $shortcutPaths.ToArray()
if ($shortcutPaths.Count -gt 0) {
    Write-LinesFileAtomic -Path $shortcutListPath -Lines $shortcutPaths.ToArray()
} elseif (Test-Path -LiteralPath $shortcutListPath -PathType Leaf) {
    Remove-Item -LiteralPath $shortcutListPath -Force -ErrorAction SilentlyContinue
}

if (-not $NoLaunch) {
    Write-Stage "Abriendo Spotlite..."
    Start-Process -FilePath $exePath
}

Write-Stage "Instalación completada."
Write-Host ""
Write-Host "Spotlite instalado en $installFull"
Write-Host "Datos en $dataFull"
Write-Host "Hotkey: Alt+Space (fallback Ctrl+Shift+Space si Alt+Space está ocupado)."
$uninstallPath = Join-Path $installFull "uninstall.ps1"
Write-Host "Para desinstalar: powershell -NoProfile -ExecutionPolicy Bypass -File `"$uninstallPath`" -PurgeData"
