#Requires -Version 5.1
<#
.SYNOPSIS
  Extrae del CHANGELOG.md la seccion exacta de una version para las notas de release.

.DESCRIPTION
  - Lee el changelog como UTF-8 real (decodifica UTF-8 correctamente) y normaliza los saltos de linea.
  - Busca exactamente una linea '## [<Version>]'; si no existe lanza un error inmediato
    (no cae al changelog completo).
  - Extrae desde esa linea hasta la siguiente cabecera '## ['.
  - Escribe OutNotesPath en UTF-8 sin BOM.
  - Si se indica OutBodyPath, elimina solo la cabecera inicial '## [<Version>]...' junto con
    su salto de linea, aplica Trim() y escribe el resultado en UTF-8 sin BOM.

.PARAMETER Version
  Version sin prefijo 'v', por ejemplo 0.1.0.

.PARAMETER ChangelogPath
  Ruta al CHANGELOG.md.

.PARAMETER OutNotesPath
  Ruta del archivo de notas (incluye la cabecera de la version).

.PARAMETER OutBodyPath
  Ruta opcional del archivo de cuerpo (sin la cabecera de la version).

.EXAMPLE
  .\scripts\extract-changelog.ps1 -Version 0.1.0 -ChangelogPath CHANGELOG.md -OutNotesPath notes.md -OutBodyPath body.md
#>
[CmdletBinding()]
param(
    [string]$Version = "",
    [string]$ChangelogPath = "",
    [string]$OutNotesPath = "",
    [string]$OutBodyPath = ""
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($Version)) { throw "El parametro -Version es obligatorio." }
if ([string]::IsNullOrWhiteSpace($ChangelogPath)) { throw "El parametro -ChangelogPath es obligatorio." }
if ([string]::IsNullOrWhiteSpace($OutNotesPath)) { throw "El parametro -OutNotesPath es obligatorio." }

$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Write-Utf8File {
    param([string]$Path, [string]$Content)
    $full = [IO.Path]::GetFullPath($Path)
    $parent = Split-Path -Parent $full
    if ($parent -and -not [IO.Directory]::Exists($parent)) {
        [void][IO.Directory]::CreateDirectory($parent)
    }
    [IO.File]::WriteAllText($full, $Content, $utf8NoBom)
}

$changelogFull = [IO.Path]::GetFullPath($ChangelogPath)
if (-not [IO.File]::Exists($changelogFull)) {
    throw "No se encontro el changelog en $changelogFull"
}

$text = [IO.File]::ReadAllText($changelogFull, $utf8NoBom)
$text = $text -replace "`r`n", "`n"
$text = $text -replace "`r", "`n"
$lines = $text -split "`n"

$headerPattern = '^## \[' + [regex]::Escape($Version) + '\]'
$headerIndexes = New-Object System.Collections.Generic.List[int]
for ($i = 0; $i -lt $lines.Count; $i++) {
    if ([regex]::IsMatch($lines[$i], $headerPattern)) {
        $headerIndexes.Add($i)
    }
}

if ($headerIndexes.Count -eq 0) {
    throw "No se encontro la seccion '## [$Version]' en $changelogFull"
}
if ($headerIndexes.Count -gt 1) {
    throw "Se encontro mas de una seccion '## [$Version]' en $changelogFull"
}

$start = $headerIndexes[0]
$end = $lines.Count
for ($i = $start + 1; $i -lt $lines.Count; $i++) {
    if ($lines[$i] -match '^## \[') {
        $end = $i
        break
    }
}

$notesLines = @($lines[$start..($end - 1)])
$notesText = ($notesLines -join "`n").TrimEnd() + "`n"

$notesFull = [IO.Path]::GetFullPath($OutNotesPath)
Write-Utf8File -Path $notesFull -Content $notesText

if (-not [string]::IsNullOrWhiteSpace($OutBodyPath)) {
    $bodyHeaderPattern = '^## \[' + [regex]::Escape($Version) + '\][^\n]*(?:\r?\n)?'
    $bodyText = [regex]::Replace($notesText, $bodyHeaderPattern, '')
    $bodyText = $bodyText.Trim()
    $bodyFull = [IO.Path]::GetFullPath($OutBodyPath)
    Write-Utf8File -Path $bodyFull -Content $bodyText
}
