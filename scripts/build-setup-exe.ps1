#Requires -Version 5.1
<#
.SYNOPSIS
  Compila el lanzador gráfico SpotliteSetup.exe (WinExe sin consola) con csc de .NET Framework.

.DESCRIPTION
  Embebe installer-wizard.ps1, install-release.ps1, uninstall.ps1, Desinstalar Spotlite.cmd,
  uninstaller-wizard.ps1 y spotlite.png como recursos para que el .exe funcione incluso si se mueve
  solo; los binarios spotlite.exe y spotlite-cli.exe deben estar junto a él (salvo en modo --uninstall).

  La versión se toma de la sección [workspace.package] de Cargo.toml (o del parámetro -Version)
  y se inyecta en un AssemblyInfo.cs temporal; el manifiesto DPI-aware se genera en un app.manifest
  temporal. Ambos archivos se pasan a csc y se borran siempre en el bloque finally.

  Después de compilar se verifica que el .exe contiene exactamente los seis recursos embebidos,
  que tiene icono asociado real y que FileVersionInfo.ProductVersion coincide con la versión esperada.
#>
[CmdletBinding()]
param(
    [string]$OutPath = "",
    [string]$CscPath = "",
    [string]$Version = "",
    [string]$CargoToml = ""
)

$ErrorActionPreference = "Stop"

function Get-CargoWorkspaceVersion {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "No se encontró Cargo.toml en $Path para leer la versión."
    }
    $inSection = $false
    foreach ($line in [IO.File]::ReadAllLines($Path)) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[(?<section>[^\]]+)\]$') {
            $inSection = ($Matches['section'].Trim() -eq 'workspace.package')
            continue
        }
        if (-not $inSection) { continue }
        if ($trimmed -match '^version\s*=\s*["''](?<version>[^"'']+)["'']') {
            return $Matches['version'].Trim()
        }
    }
    throw "No se encontró 'version = ""...""' en la sección [workspace.package] de $Path."
}

function Assert-SimpleSemVer {
    param([string]$Value)
    if ([string]::IsNullOrWhiteSpace($Value)) {
        throw "La versión está vacía; se esperaba SemVer simple (MAYOR.MENOR.PARCHE, por ejemplo 0.1.0)."
    }
    $pattern = '^(?<major>0|[1-9]\d*)\.(?<minor>0|[1-9]\d*)\.(?<patch>0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$'
    $match = [regex]::Match($Value, $pattern)
    if (-not $match.Success) {
        throw "Versión no válida '$Value': se esperaba SemVer simple (MAYOR.MENOR.PARCHE, por ejemplo 0.1.0)."
    }
    $parts = @{}
    foreach ($part in @('major', 'minor', 'patch')) {
        $number = 0
        if (-not [int]::TryParse($match.Groups[$part].Value, [ref]$number) -or $number -gt 65535) {
            throw "Versión no válida '$Value': el componente $part debe estar entre 0 y 65535."
        }
        $parts[$part] = $number
    }
    return $parts
}

function Assert-SetupExe {
    param(
        [string]$Path,
        [string]$ExpectedVersion,
        [string[]]$ResourceNames
    )

    $bytes = [IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -eq 0) {
        throw "El ejecutable generado está vacío: $Path"
    }

    # Assembly.Load(byte[]) lee el ensamblado en memoria y no bloquea el archivo en disco.
    $assembly = [Reflection.Assembly]::Load($bytes)
    $actual = @($assembly.GetManifestResourceNames() | Sort-Object)
    $expected = @($ResourceNames | Sort-Object)
    $missing = @($expected | Where-Object { $actual -notcontains $_ })
    $extra = @($actual | Where-Object { $expected -notcontains $_ })
    if ($missing.Count -gt 0 -or $extra.Count -gt 0) {
        throw ("El ejecutable no contiene exactamente los recursos esperados. Faltan: [{0}]; sobran: [{1}]; encontrados: [{2}]." -f ($missing -join ", "), ($extra -join ", "), ($actual -join ", "))
    }
    Write-Verbose ("Recursos embebidos verificados: " + ($actual -join ", "))

    try {
        Add-Type -AssemblyName System.Drawing -ErrorAction SilentlyContinue
        $icon = [System.Drawing.Icon]::ExtractAssociatedIcon($Path)
        if ($null -eq $icon) {
            throw "El ejecutable generado no tiene un icono asociado extraíble: $Path"
        }
    } catch {
        if ($_.Exception.Message -like "*no tiene un icono asociado*") { throw }
        Write-Verbose "No se pudo comprobar el icono asociado con System.Drawing: $($_.Exception.Message)"
    }

    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($Path)
    if ([string]::IsNullOrEmpty($info.ProductVersion)) {
        Write-Verbose "No se pudo leer ProductVersion del ejecutable; se omite esa comprobación."
    } elseif ($info.ProductVersion -ne $ExpectedVersion) {
        throw "ProductVersion del ejecutable ('$($info.ProductVersion)') no coincide con la versión esperada ('$ExpectedVersion')."
    } else {
        Write-Verbose "ProductVersion verificado: $($info.ProductVersion)"
    }
}

if ([string]::IsNullOrWhiteSpace($OutPath)) {
    $OutPath = Join-Path (Split-Path -Parent $PSScriptRoot) "target\release\SpotliteSetup.exe"
}
if ([string]::IsNullOrWhiteSpace($CargoToml)) {
    $CargoToml = Join-Path (Split-Path -Parent $PSScriptRoot) "Cargo.toml"
}
if ([string]::IsNullOrWhiteSpace($CscPath)) {
    $candidates = @(
        (Join-Path $env:WINDIR "Microsoft.NET\Framework64\v4.0.30319\csc.exe"),
        (Join-Path $env:WINDIR "Microsoft.NET\Framework\v4.0.30319\csc.exe")
    )
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { $CscPath = $candidate; break }
    }
}
if ([string]::IsNullOrWhiteSpace($CscPath) -or -not (Test-Path -LiteralPath $CscPath -PathType Leaf)) {
    throw "No se encontró csc.exe de .NET Framework 4.x para compilar SpotliteSetup.exe."
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    $Version = Get-CargoWorkspaceVersion -Path $CargoToml
}
$Version = $Version.Trim()
$semver = Assert-SimpleSemVer -Value $Version
$numericVersion = "$($semver['major']).$($semver['minor']).$($semver['patch']).0"

$source = Join-Path $PSScriptRoot "SpotliteSetup.cs"
if (-not (Test-Path -LiteralPath $source -PathType Leaf)) { throw "No se encontró $source" }
$repoRoot = Split-Path -Parent $PSScriptRoot
$iconPath = Join-Path $repoRoot "assets\spotlite.ico"
if (-not (Test-Path -LiteralPath $iconPath -PathType Leaf)) {
    throw "No se encontró el icono de Spotlite en $iconPath; restaura assets\spotlite.ico antes de compilar."
}
$logoPath = Join-Path $repoRoot "assets\spotlite.png"
if (-not (Test-Path -LiteralPath $logoPath -PathType Leaf)) {
    throw "No se encontró el logo de Spotlite en $logoPath; restaura assets\spotlite.png antes de compilar."
}

$resources = @(
    @{ Path = (Join-Path $PSScriptRoot "installer-wizard.ps1"); Name = "wizard.ps1" },
    @{ Path = (Join-Path $PSScriptRoot "install-release.ps1"); Name = "release.ps1" },
    @{ Path = (Join-Path $PSScriptRoot "uninstall.ps1"); Name = "uninstall.ps1" },
    @{ Path = (Join-Path $PSScriptRoot "Desinstalar Spotlite.cmd"); Name = "uninstall.cmd" },
    @{ Path = (Join-Path $PSScriptRoot "uninstaller-wizard.ps1"); Name = "uninstaller-wizard.ps1" },
    @{ Path = $logoPath; Name = "spotlite.png" }
)
foreach ($res in $resources) {
    if (-not (Test-Path -LiteralPath $res.Path -PathType Leaf)) { throw "No se encontró el recurso $($res.Path)" }
}

$outFull = [IO.Path]::GetFullPath($OutPath)
$outDir = Split-Path -Parent $outFull
if ($outDir -and -not (Test-Path -LiteralPath $outDir -PathType Container)) {
    [void][IO.Directory]::CreateDirectory($outDir)
}

$tempDir = Join-Path ([IO.Path]::GetTempPath()) ("spotlite-setup-build-" + [Guid]::NewGuid().ToString("N"))
[void][IO.Directory]::CreateDirectory($tempDir)
$assemblyInfoPath = Join-Path $tempDir "AssemblyInfo.cs"
$manifestPath = Join-Path $tempDir "app.manifest"

try {
    $assemblyInfoLines = @(
        "using System.Reflection;",
        "",
        "[assembly: AssemblyTitle(""Instalador de Spotlite"")]",
        "[assembly: AssemblyProduct(""Spotlite"")]",
        "[assembly: AssemblyDescription(""Asistente gráfico para instalar Spotlite en Windows"")]",
        "[assembly: AssemblyCompany(""Spotlite"")]",
        "[assembly: AssemblyCopyright(""Copyright © Spotlite"")]",
        "[assembly: AssemblyConfiguration("""")]",
        "[assembly: AssemblyVersion(""$numericVersion"")]",
        "[assembly: AssemblyFileVersion(""$numericVersion"")]",
        "[assembly: AssemblyInformationalVersion(""$Version"")]"
    )
    # UTF-8 con BOM para que csc de .NET Framework lea bien las tildes del AssemblyInfo.cs.
    [IO.File]::WriteAllText($assemblyInfoPath, ($assemblyInfoLines -join "`r`n") + "`r`n", (New-Object System.Text.UTF8Encoding($true)))

    $manifestLines = @(
        '<?xml version="1.0" encoding="utf-8"?>',
        '<assembly manifestVersion="1.0" xmlns="urn:schemas-microsoft-com:asm.v1">',
        '  <assemblyIdentity version="1.0.0.0" name="SpotliteSetup.app" />',
        '  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v2">',
        '    <security>',
        '      <requestedPrivileges xmlns="urn:schemas-microsoft-com:asm.v3">',
        '        <requestedExecutionLevel level="asInvoker" uiAccess="false" />',
        '      </requestedPrivileges>',
        '    </security>',
        '  </trustInfo>',
        '  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">',
        '    <application>',
        '      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}" />',
        '    </application>',
        '  </compatibility>',
        '  <application xmlns="urn:schemas-microsoft-com:asm.v3">',
        '    <windowsSettings>',
        '      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>',
        '      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, SystemAware</dpiAwareness>',
        '    </windowsSettings>',
        '  </application>',
        '</assembly>'
    )
    [IO.File]::WriteAllText($manifestPath, ($manifestLines -join "`r`n") + "`r`n", (New-Object System.Text.UTF8Encoding($false)))

    $cscArgs = @(
        "/nologo",
        "/target:winexe",
        "/optimize+",
        "/out:$outFull",
        "/win32manifest:$manifestPath",
        "/win32icon:$iconPath",
        "/reference:System.dll",
        "/reference:System.Windows.Forms.dll"
    )
    foreach ($res in $resources) {
        $cscArgs += "/resource:$($res.Path),$($res.Name)"
    }
    $cscArgs += $assemblyInfoPath
    $cscArgs += $source

    $previousEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $cscOutput = & $CscPath @cscArgs 2>&1
        $cscCode = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previousEap
    }
    if ($cscCode -ne 0) {
        $cscText = (@($cscOutput) | ForEach-Object { $_.ToString() }) -join " "
        throw "csc falló (código $cscCode): $cscText"
    }
    if (-not (Test-Path -LiteralPath $outFull -PathType Leaf)) {
        throw "No se generó SpotliteSetup.exe en $outFull"
    }

    Assert-SetupExe -Path $outFull -ExpectedVersion $Version -ResourceNames @($resources | ForEach-Object { $_.Name })
    Write-Output $outFull
} finally {
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
