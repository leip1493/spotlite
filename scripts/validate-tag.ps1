#Requires -Version 5.1
<#
.SYNOPSIS
  Valida que un tag de release (vX.Y.Z) coincida con la version del workspace en Cargo.toml.

.DESCRIPTION
  - Exige un tag SemVer estricto con prefijo 'v' minuscula.
  - Lee la version de [workspace.package] en Cargo.toml o, si no existe, de la primera
    linea 'version = "..."'.
  - Si la version no coincide lanza un error (codigo de salida distinto de 0).
  - Si coincide escribe SOLO la version sin 'v' por stdout (sin ruido ni colores).

.PARAMETER Tag
  Tag a validar, por ejemplo v0.1.0.

.PARAMETER CargoToml
  Ruta al Cargo.toml del workspace.

.EXAMPLE
  .\scripts\validate-tag.ps1 -Tag v0.1.0 -CargoToml Cargo.toml
#>
[CmdletBinding()]
param(
    [string]$Tag = "",
    [string]$CargoToml = ""
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($Tag)) { throw "El parametro -Tag es obligatorio." }
if ([string]::IsNullOrWhiteSpace($CargoToml)) { throw "El parametro -CargoToml es obligatorio." }

$tagPattern = '^v(\d+\.\d+\.\d+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?)$'
if ($Tag -cnotmatch $tagPattern) {
    throw "Tag invalido '$Tag': debe cumplir v<major>.<minor>.<patch> con prerelease/build opcionales."
}
$tagVersion = $Matches[1]

$cargoFull = [IO.Path]::GetFullPath($CargoToml)
if (-not [IO.File]::Exists($cargoFull)) {
    throw "No se encontro Cargo.toml en $cargoFull"
}

$text = Get-Content -LiteralPath $cargoFull -Raw -Encoding UTF8
$text = $text -replace "`r`n", "`n"
$text = $text -replace "`r", "`n"
$lines = $text -split "`n"

$inWorkspacePackage = $false
$workspaceVersion = $null
$firstVersion = $null
$versionPattern = '^version\s*=\s*"([^"]+)"'

foreach ($line in $lines) {
    if ($line -match '^\s*\[([^\]]+)\]\s*$') {
        $inWorkspacePackage = ($Matches[1].Trim() -ieq "workspace.package")
        continue
    }
    if (-not $inWorkspacePackage -and $null -ne $firstVersion) { continue }
    $match = [regex]::Match($line, $versionPattern)
    if ($match.Success) {
        $value = $match.Groups[1].Value
        if ($null -eq $firstVersion) { $firstVersion = $value }
        if ($inWorkspacePackage -and $null -eq $workspaceVersion) { $workspaceVersion = $value }
    }
}

$cargoVersion = $workspaceVersion
if ($null -eq $cargoVersion) { $cargoVersion = $firstVersion }
if ([string]::IsNullOrWhiteSpace($cargoVersion)) {
    throw "No se encontro la version en $cargoFull"
}

if ($cargoVersion -cne $tagVersion) {
    throw "El tag $Tag (version $tagVersion) no coincide con la version $cargoVersion de $cargoFull"
}

Write-Output $tagVersion
