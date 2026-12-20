#Requires -Version 5.1
<#
.SYNOPSIS
  Pruebas Pester 3.4 para los scripts de instalacion/desinstalacion y helpers de release.
#>

$script:ScriptsDir = Split-Path -Parent $PSScriptRoot
$script:RepoRoot = Split-Path -Parent $script:ScriptsDir
$script:Uninstall = Join-Path $script:ScriptsDir "uninstall.ps1"
$script:InstallRelease = Join-Path $script:ScriptsDir "install-release.ps1"
$script:ValidateTag = Join-Path $script:ScriptsDir "validate-tag.ps1"
$script:ExtractChangelog = Join-Path $script:ScriptsDir "extract-changelog.ps1"
$script:UninstallCmd = Join-Path $script:ScriptsDir "Desinstalar Spotlite.cmd"
$script:CiYml = Join-Path $script:RepoRoot ".github\workflows\ci.yml"
$script:ReleaseYml = Join-Path $script:RepoRoot ".github\workflows\release.yml"
$script:CargoToml = Join-Path $script:RepoRoot "Cargo.toml"
$script:PsExe = Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"
if (-not (Test-Path -LiteralPath $script:PsExe)) { $script:PsExe = "powershell.exe" }

function ConvertTo-ArgQuoted {
    param([string]$Value)
    if ($null -eq $Value) { return '""' }
    if ($Value -eq "") { return '""' }
    if ($Value -notmatch '[\s"]') { return $Value }
    $escaped = $Value -replace '(\\*)"', '$1$1\"'
    $escaped = $escaped -replace '(\\+)$', '$1$1'
    return '"' + $escaped + '"'
}

function Invoke-ProcessFile {
    param(
        [string]$FilePath,
        [string]$Arguments = "",
        [string]$WorkingDirectory = "",
        [hashtable]$Environment = @{}
    )
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $FilePath
    $psi.Arguments = $Arguments
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    if ($WorkingDirectory) { $psi.WorkingDirectory = $WorkingDirectory }
    foreach ($key in @($Environment.Keys)) {
        $psi.EnvironmentVariables[$key] = [string]$Environment[$key]
    }
    $proc = New-Object System.Diagnostics.Process
    $proc.StartInfo = $psi
    try {
        [void]$proc.Start()
        $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
        $stderrTask = $proc.StandardError.ReadToEndAsync()
        $proc.WaitForExit()
        $stdout = $stdoutTask.Result
        $stderr = $stderrTask.Result
        $code = $proc.ExitCode
    } finally {
        $proc.Dispose()
    }
    $text = ""
    if ($stdout -and $stderr) {
        $text = $stdout + "`n" + $stderr
    } elseif ($stdout) {
        $text = $stdout
    } elseif ($stderr) {
        $text = $stderr
    }
    return New-Object psobject -Property @{ Code = $code; Output = $text }
}

function Invoke-ScriptFile {
    param(
        [string]$ScriptPath,
        [string[]]$Arguments = @(),
        [string]$WorkingDirectory = "",
        [hashtable]$Environment = @{}
    )
    $parts = New-Object System.Collections.Generic.List[string]
    $parts.Add("-NoProfile")
    $parts.Add("-ExecutionPolicy")
    $parts.Add("Bypass")
    $parts.Add("-File")
    $parts.Add((ConvertTo-ArgQuoted $ScriptPath))
    foreach ($arg in $Arguments) {
        if ($null -eq $arg) { continue }
        $parts.Add((ConvertTo-ArgQuoted ([string]$arg)))
    }
    $psiArgs = $parts -join " "
    try {
        $result = Invoke-ProcessFile -FilePath $script:PsExe -Arguments $psiArgs -WorkingDirectory $WorkingDirectory -Environment $Environment
    } finally {
        $global:LASTEXITCODE = 0
    }
    $global:LASTEXITCODE = 0
    return $result
}

function Invoke-WrapperCmd {
    param(
        [string]$CmdPath,
        [string[]]$Arguments = @(),
        [string]$WorkingDirectory = "",
        [hashtable]$Environment = @{}
    )
    $argParts = @()
    foreach ($arg in $Arguments) {
        if ($null -eq $arg) { continue }
        $argParts += (ConvertTo-ArgQuoted ([string]$arg))
    }
    $argText = $argParts -join " "
    $inner = 'call "' + $CmdPath + '"'
    if ($argText) { $inner = $inner + " " + $argText }
    $cmdLine = '/d /s /c "' + $inner + '"'
    $cmdExe = Join-Path $env:SystemRoot "System32\cmd.exe"
    return Invoke-ProcessFile -FilePath $cmdExe -Arguments $cmdLine -WorkingDirectory $WorkingDirectory -Environment $Environment
}

function New-Sandbox {
    $root = Join-Path ([IO.Path]::GetTempPath()) ("spotlite-pester-" + [guid]::NewGuid().ToString("N"))
    [void][IO.Directory]::CreateDirectory($root)
    return $root
}

function Remove-Sandbox {
    param([string]$Path)
    if (-not $Path) { return }
    if ([IO.Directory]::Exists($Path)) {
        try { Remove-Item -LiteralPath $Path -Recurse -Force -ErrorAction Stop } catch { }
    } elseif ([IO.File]::Exists($Path)) {
        try { Remove-Item -LiteralPath $Path -Force -ErrorAction Stop } catch { }
    }
}

function Write-TextFile {
    param([string]$Path, [string]$Content)
    $parent = Split-Path -Parent $Path
    if ($parent -and -not [IO.Directory]::Exists($parent)) {
        [void][IO.Directory]::CreateDirectory($parent)
    }
    [IO.File]::WriteAllText($Path, $Content, (New-Object System.Text.UTF8Encoding($false)))
}

function Read-TextUtf8 {
    param([string]$Path)
    return [IO.File]::ReadAllText($Path, (New-Object System.Text.UTF8Encoding($false)))
}

function Test-HasUtf8Bom {
    param([string]$Path)
    $bytes = [IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 3) { return $false }
    return ($bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF)
}

function New-ChangelogFixture {
    param([string]$Path, [string]$Newline)
    $nTilde = [string][char]0x00F1
    $aAcute = [string][char]0x00E1
    $eAcute = [string][char]0x00E9
    $iAcute = [string][char]0x00ED
    $oAcute = [string][char]0x00F3
    $uAcute = [string][char]0x00FA
    $uDiaer = [string][char]0x00FC
    $emdash = [string][char]0x2014
    $rarrow = [string][char]0x2192
    $rocket = [char]::ConvertFromUtf32(0x1F680)
    $lines = @(
        "# Changelog",
        "",
        "## [0.1.0-previa] - 2026-01-01",
        "",
        "Texto de la version previa que no debe aparecer.",
        "",
        "## [0.2.0] - 2026-02-02",
        "",
        "Novedades con acentos: $nTilde $aAcute $eAcute $iAcute $oAcute $uAcute $uDiaer $emdash r$aAcute pido $rarrow listo $rocket.",
        "",
        "### A${nTilde}adido",
        "",
        "- Funci${oAcute}$nTilde de configuraci${oAcute}$nTilde y autenticaci${oAcute}$nTilde.",
        "",
        "## [0.1.0] - 2025-12-01",
        "",
        "Texto de la version siguiente que no debe aparecer."
    )
    Write-TextFile $Path (($lines -join $Newline) + $Newline)
}

Describe "Parseo de todos los scripts" {
    $parseCases = @(
        Get-ChildItem -LiteralPath $script:ScriptsDir -Filter "*.ps1" -File | ForEach-Object {
            @{ Name = $_.Name; File = $_.FullName }
        }
    )

    It "scripts/ contiene los scripts esperados" {
        $names = @($parseCases | ForEach-Object { $_.Name })
        ($names -contains "install.ps1") | Should Be $true
        ($names -contains "install-release.ps1") | Should Be $true
        ($names -contains "uninstall.ps1") | Should Be $true
        ($names -contains "validate-tag.ps1") | Should Be $true
        ($names -contains "extract-changelog.ps1") | Should Be $true
    }

    It "parsea sin errores el archivo <Name>" -TestCases $parseCases {
        param($Name, $File)
        $tokens = $null
        $errors = $null
        [void][System.Management.Automation.Language.Parser]::ParseFile($File, [ref]$tokens, [ref]$errors)
        $errors.Count | Should Be 0
    }
}

Describe "validate-tag.ps1" {
    It "acepta v0.1.0 y devuelve solo 0.1.0" {
        $r = Invoke-ScriptFile $script:ValidateTag @("-Tag", "v0.1.0", "-CargoToml", $script:CargoToml)
        $r.Code | Should Be 0
        $lines = @($r.Output -split "\r?\n" | Where-Object { $_ -ne "" })
        $lines.Count | Should Be 1
        $lines[0] | Should Be "0.1.0"
    }

    It "acepta prerelease semver si coincide con Cargo.toml" {
        $sandbox = New-Sandbox
        try {
            $toml = Join-Path $sandbox "Cargo.toml"
            Write-TextFile $toml "[workspace.package]`nversion = `"1.2.3-rc.1`"`nedition = `"2024`"`n"
            $r = Invoke-ScriptFile $script:ValidateTag @("-Tag", "v1.2.3-rc.1", "-CargoToml", $toml)
            $r.Code | Should Be 0
            $r.Output.Trim() | Should Be "1.2.3-rc.1"
        } finally { Remove-Sandbox $sandbox }
    }

    It "acepta build metadata semver si coincide con Cargo.toml" {
        $sandbox = New-Sandbox
        try {
            $toml = Join-Path $sandbox "Cargo.toml"
            Write-TextFile $toml "[workspace.package]`nversion = `"1.2.3+build.5`"`n"
            $r = Invoke-ScriptFile $script:ValidateTag @("-Tag", "v1.2.3+build.5", "-CargoToml", $toml)
            $r.Code | Should Be 0
            $r.Output.Trim() | Should Be "1.2.3+build.5"
        } finally { Remove-Sandbox $sandbox }
    }

    It "prefiere la version de [workspace.package]" {
        $sandbox = New-Sandbox
        try {
            $toml = Join-Path $sandbox "Cargo.toml"
            Write-TextFile $toml "[package]`nname = `"x`"`nversion = `"9.9.9`"`n`n[workspace.package]`nversion = `"2.0.0`"`n`n[profile.release]`nopt-level = 3`n"
            $r = Invoke-ScriptFile $script:ValidateTag @("-Tag", "v2.0.0", "-CargoToml", $toml)
            $r.Code | Should Be 0
            $r.Output.Trim() | Should Be "2.0.0"
        } finally { Remove-Sandbox $sandbox }
    }

    It "usa la primera linea version si no hay [workspace.package]" {
        $sandbox = New-Sandbox
        try {
            $toml = Join-Path $sandbox "Cargo.toml"
            Write-TextFile $toml "[package]`nname = `"x`"`nversion = `"3.4.5`"`n"
            $r = Invoke-ScriptFile $script:ValidateTag @("-Tag", "v3.4.5", "-CargoToml", $toml)
            $r.Code | Should Be 0
            $r.Output.Trim() | Should Be "3.4.5"
        } finally { Remove-Sandbox $sandbox }
    }

    It "rechaza un tag que no coincide con Cargo.toml" {
        $r = Invoke-ScriptFile $script:ValidateTag @("-Tag", "v0.2.0", "-CargoToml", $script:CargoToml)
        $r.Code | Should Not Be 0
    }

    $invalidTags = @(
        @{ Tag = "vv0.1.0" },
        @{ Tag = "0.1.0" },
        @{ Tag = "v0.1" },
        @{ Tag = "v0.1.0 " },
        @{ Tag = " v0.1.0" },
        @{ Tag = "v0.1.0.0" },
        @{ Tag = "V0.1.0" },
        @{ Tag = "v0.1.0 extra" },
        @{ Tag = "v0.1.0-" }
    )

    It "rechaza tag invalido: '<Tag>'" -TestCases $invalidTags {
        param($Tag)
        $r = Invoke-ScriptFile $script:ValidateTag @("-Tag", $Tag, "-CargoToml", $script:CargoToml)
        $r.Code | Should Not Be 0
        ($r.Output.Trim() -eq "0.1.0") | Should Be $false
    }
}

Describe "extract-changelog.ps1" {
    It "extrae la seccion con CRLF, UTF-8 real y sin texto de otra version" {
        $sandbox = New-Sandbox
        try {
            $cl = Join-Path $sandbox "CHANGELOG.md"
            $notes = Join-Path $sandbox "notes.md"
            $body = Join-Path $sandbox "body.md"
            New-ChangelogFixture $cl "`r`n"
            $r = Invoke-ScriptFile $script:ExtractChangelog @("-Version", "0.2.0", "-ChangelogPath", $cl, "-OutNotesPath", $notes, "-OutBodyPath", $body)
            $r.Code | Should Be 0
            (Test-Path -LiteralPath $notes) | Should Be $true
            (Test-Path -LiteralPath $body) | Should Be $true
            (Test-HasUtf8Bom $notes) | Should Be $false
            (Test-HasUtf8Bom $body) | Should Be $false

            $notesText = Read-TextUtf8 $notes
            $bodyText = Read-TextUtf8 $body
            $notesText.Contains("## [0.2.0] - 2026-02-02") | Should Be $true
            $notesText | Should Not Match "version previa"
            $notesText | Should Not Match "version siguiente"
            $notesText.Contains([string][char]0x00C3) | Should Be $false
            $notesText.Contains([string][char]0x00C2) | Should Be $false

            $nTilde = [string][char]0x00F1
            $aAcute = [string][char]0x00E1
            $eAcute = [string][char]0x00E9
            $iAcute = [string][char]0x00ED
            $oAcute = [string][char]0x00F3
            $uAcute = [string][char]0x00FA
            $uDiaer = [string][char]0x00FC
            $emdash = [string][char]0x2014
            $rarrow = [string][char]0x2192
            $rocket = [char]::ConvertFromUtf32(0x1F680)

            $notesText.Contains($nTilde) | Should Be $true
            $notesText.Contains($aAcute) | Should Be $true
            $notesText.Contains($eAcute) | Should Be $true
            $notesText.Contains($iAcute) | Should Be $true
            $notesText.Contains($oAcute) | Should Be $true
            $notesText.Contains($uAcute) | Should Be $true
            $notesText.Contains($uDiaer) | Should Be $true
            $notesText.Contains($emdash) | Should Be $true
            $notesText.Contains($rarrow) | Should Be $true
            $notesText.Contains($rocket) | Should Be $true

            $bodyText.StartsWith("##") | Should Be $false
            $bodyText.StartsWith("`r") | Should Be $false
            $bodyText.StartsWith("`n") | Should Be $false
            $bodyText.Contains([string][char]0x00C3) | Should Be $false
            $bodyText.Contains("## [0.2.0]") | Should Be $false
            $bodyText | Should Match "Novedades con acentos"
            $bodyText.Contains($nTilde) | Should Be $true
            $bodyText.Contains($rocket) | Should Be $true
            ($bodyText -eq $bodyText.Trim()) | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }

    It "extrae la seccion con LF, UTF-8 real y body sin CRLF inicial" {
        $sandbox = New-Sandbox
        try {
            $cl = Join-Path $sandbox "CHANGELOG.md"
            $notes = Join-Path $sandbox "notes.md"
            $body = Join-Path $sandbox "body.md"
            New-ChangelogFixture $cl "`n"
            $r = Invoke-ScriptFile $script:ExtractChangelog @("-Version", "0.2.0", "-ChangelogPath", $cl, "-OutNotesPath", $notes, "-OutBodyPath", $body)
            $r.Code | Should Be 0
            (Test-HasUtf8Bom $notes) | Should Be $false
            (Test-HasUtf8Bom $body) | Should Be $false

            $notesText = Read-TextUtf8 $notes
            $bodyText = Read-TextUtf8 $body
            $notesText.Contains("## [0.2.0] - 2026-02-02") | Should Be $true
            $notesText | Should Not Match "version previa"
            $notesText | Should Not Match "version siguiente"
            $notesText.Contains([string][char]0x00C3) | Should Be $false
            $bodyText.StartsWith("##") | Should Be $false
            $bodyText.StartsWith("`r") | Should Be $false
            $bodyText.StartsWith("`n") | Should Be $false
            $bodyText | Should Match "Novedades con acentos"
            $bodyText.Contains("- Funci") | Should Be $true
            ($bodyText -eq $bodyText.Trim()) | Should Be $true
            $bodyText.Contains([char]::ConvertFromUtf32(0x1F680)) | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }

    It "escribe solo las notas si no se pasa OutBodyPath" {
        $sandbox = New-Sandbox
        try {
            $cl = Join-Path $sandbox "CHANGELOG.md"
            $notes = Join-Path $sandbox "notes.md"
            New-ChangelogFixture $cl "`n"
            $r = Invoke-ScriptFile $script:ExtractChangelog @("-Version", "0.2.0", "-ChangelogPath", $cl, "-OutNotesPath", $notes)
            $r.Code | Should Be 0
            (Test-Path -LiteralPath $notes) | Should Be $true
            (Read-TextUtf8 $notes).Contains("## [0.2.0]") | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }

    It "falla si la version no existe sin caer al changelog completo" {
        $sandbox = New-Sandbox
        try {
            $cl = Join-Path $sandbox "CHANGELOG.md"
            $notes = Join-Path $sandbox "notes.md"
            New-ChangelogFixture $cl "`n"
            $r = Invoke-ScriptFile $script:ExtractChangelog @("-Version", "9.9.9", "-ChangelogPath", $cl, "-OutNotesPath", $notes)
            $r.Code | Should Not Be 0
            (Test-Path -LiteralPath $notes) | Should Be $false
        } finally { Remove-Sandbox $sandbox }
    }
}

Describe "uninstall.ps1" {
    It "rechaza InstallDir protegido o invalido: <Label>" -TestCases @(
        @{ Label = "raiz de unidad C:"; Path = "C:\" },
        @{ Label = "raiz con barra"; Path = "C:/" },
        @{ Label = "USERPROFILE"; Path = $env:USERPROFILE },
        @{ Label = "ancestro directo de USERPROFILE"; Path = (Split-Path -Parent $env:USERPROFILE) },
        @{ Label = "LOCALAPPDATA"; Path = $env:LOCALAPPDATA },
        @{ Label = "ancestro directo de LOCALAPPDATA"; Path = (Split-Path -Parent $env:LOCALAPPDATA) },
        @{ Label = "WINDIR"; Path = $env:WINDIR },
        @{ Label = "vacio"; Path = "   " }
    ) {
        param($Label, $Path)
        $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $Path, "-SkipTask")
        $r.Code | Should Not Be 0
    }

    It "borra archivos propios, conserva ajenos y conserva la carpeta" {
        $sandbox = New-Sandbox
        try {
            $own = @(
                "spotlite.exe", "spotlite-cli.exe", "uninstall.ps1", "Desinstalar Spotlite.cmd",
                "spotlite.exe.bak", "spotlite-cli.exe.bak", "spotlite.exe.new", "spotlite-cli.exe.new"
            )
            foreach ($name in $own) { Write-TextFile (Join-Path $sandbox $name) "x" }
            Write-TextFile (Join-Path $sandbox "keep-me.txt") "keep"
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $sandbox, "-SkipTask")
            $r.Code | Should Be 0
            foreach ($name in $own) {
                (Test-Path -LiteralPath (Join-Path $sandbox $name)) | Should Be $false
            }
            (Test-Path -LiteralPath (Join-Path $sandbox "keep-me.txt")) | Should Be $true
            (Test-Path -LiteralPath $sandbox -PathType Container) | Should Be $true
            (Read-TextUtf8 (Join-Path $sandbox "keep-me.txt")) | Should Be "keep"
        } finally { Remove-Sandbox $sandbox }
    }

    It "borra la carpeta si solo contenia archivos propios" {
        $sandbox = New-Sandbox
        try {
            $dir = Join-Path $sandbox "instalacion"
            [void][IO.Directory]::CreateDirectory($dir)
            Write-TextFile (Join-Path $dir "spotlite.exe") "x"
            Write-TextFile (Join-Path $dir "spotlite-cli.exe") "x"
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $dir, "-SkipTask")
            $r.Code | Should Be 0
            (Test-Path -LiteralPath $dir) | Should Be $false
        } finally { Remove-Sandbox $sandbox }
    }

    It "funciona con espacios y corchetes en la ruta" {
        $sandbox = New-Sandbox
        try {
            $dir = Join-Path $sandbox "carpeta con espacios [test]"
            [void][IO.Directory]::CreateDirectory($dir)
            Write-TextFile (Join-Path $dir "spotlite.exe") "x"
            Write-TextFile (Join-Path $dir "Desinstalar Spotlite.cmd") "x"
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $dir, "-SkipTask")
            $r.Code | Should Be 0
            (Test-Path -LiteralPath $dir) | Should Be $false
        } finally { Remove-Sandbox $sandbox }
    }

    It "falla si un archivo propio esta bloqueado" {
        $sandbox = New-Sandbox
        try {
            $exe = Join-Path $sandbox "spotlite.exe"
            Write-TextFile $exe "x"
            $fs = [IO.File]::Open($exe, [IO.FileMode]::Open, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
            try {
                $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $sandbox, "-SkipTask")
                $r.Code | Should Not Be 0
                (Test-Path -LiteralPath $exe) | Should Be $true
            } finally {
                $fs.Dispose()
            }
        } finally { Remove-Sandbox $sandbox }
    }

    It "no falla si la tarea programada no existe" {
        $sandbox = New-Sandbox
        try {
            Write-TextFile (Join-Path $sandbox "spotlite.exe") "x"
            $taskName = "Spotlite-Pester-NoExiste-" + [guid]::NewGuid().ToString("N")
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $sandbox, "-TaskName", $taskName)
            $r.Code | Should Be 0
            (Test-Path -LiteralPath (Join-Path $sandbox "spotlite.exe")) | Should Be $false
        } finally { Remove-Sandbox $sandbox }
    }

    It "con -PurgeData borra LOCALAPPDATA\spotlite del sandbox" {
        $sandbox = New-Sandbox
        $oldLocal = $env:LOCALAPPDATA
        try {
            $local = Join-Path $sandbox "Local"
            $data = Join-Path $local "spotlite"
            [void][IO.Directory]::CreateDirectory((Join-Path $data "index"))
            Write-TextFile (Join-Path $data "index\default.bin") "data"
            $install = Join-Path $sandbox "bin"
            [void][IO.Directory]::CreateDirectory($install)
            Write-TextFile (Join-Path $install "spotlite.exe") "x"
            $env:LOCALAPPDATA = $local
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $install, "-PurgeData", "-SkipTask")
            $r.Code | Should Be 0
            (Test-Path -LiteralPath $data) | Should Be $false
            (Test-Path -LiteralPath $sandbox) | Should Be $true
        } finally {
            if ($null -ne $oldLocal) { $env:LOCALAPPDATA = $oldLocal }
            Remove-Sandbox $sandbox
        }
    }

    It "con -PurgeData falla si LOCALAPPDATA esta vacio" {
        $sandbox = New-Sandbox
        $oldLocal = $env:LOCALAPPDATA
        try {
            Write-TextFile (Join-Path $sandbox "spotlite.exe") "x"
            $env:LOCALAPPDATA = ""
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $sandbox, "-PurgeData", "-SkipTask")
            $r.Code | Should Not Be 0
        } finally {
            if ($null -ne $oldLocal) { $env:LOCALAPPDATA = $oldLocal }
            Remove-Sandbox $sandbox
        }
    }
}

Describe "install-release.ps1" {
    It "copia binarios e instaladores a destino con espacios y corchetes" {
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            [void][IO.Directory]::CreateDirectory($src)
            Write-TextFile (Join-Path $src "spotlite.exe") "APP-BIN"
            Write-TextFile (Join-Path $src "spotlite-cli.exe") "CLI-BIN"
            Write-TextFile (Join-Path $src "uninstall.ps1") "UNINSTALL-SCRIPT"
            Write-TextFile (Join-Path $src "Desinstalar Spotlite.cmd") "CMD-SCRIPT"
            $dest = Join-Path $sandbox "destino con espacios [inst]"
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-NoIndex", "-NoAutostart", "-NoLaunch")
            $r.Code | Should Be 0
            (Test-Path -LiteralPath (Join-Path $dest "spotlite.exe")) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $dest "spotlite-cli.exe")) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $dest "uninstall.ps1")) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $dest "Desinstalar Spotlite.cmd")) | Should Be $true
            (Read-TextUtf8 (Join-Path $dest "spotlite.exe")) | Should Be "APP-BIN"
            (Read-TextUtf8 (Join-Path $dest "spotlite-cli.exe")) | Should Be "CLI-BIN"
            (Read-TextUtf8 (Join-Path $dest "uninstall.ps1")) | Should Be "UNINSTALL-SCRIPT"
            (Read-TextUtf8 (Join-Path $dest "Desinstalar Spotlite.cmd")) | Should Be "CMD-SCRIPT"
            $r.Output | Should Match "uninstall\.ps1"
            $r.Output.Contains((Join-Path $dest "uninstall.ps1")) | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }

    It "falla con mensaje claro si falta spotlite-cli.exe" {
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            [void][IO.Directory]::CreateDirectory($src)
            Write-TextFile (Join-Path $src "spotlite.exe") "APP-BIN"
            $dest = Join-Path $sandbox "destino"
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-NoIndex", "-NoAutostart", "-NoLaunch")
            $r.Code | Should Not Be 0
            $r.Output | Should Match "spotlite-cli\.exe"
        } finally { Remove-Sandbox $sandbox }
    }

    It "rechaza InstallDir en la raiz de unidad" {
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            [void][IO.Directory]::CreateDirectory($src)
            Write-TextFile (Join-Path $src "spotlite.exe") "APP-BIN"
            Write-TextFile (Join-Path $src "spotlite-cli.exe") "CLI-BIN"
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", "C:\", "-NoIndex", "-NoAutostart", "-NoLaunch")
            $r.Code | Should Not Be 0
        } finally { Remove-Sandbox $sandbox }
    }

    It "rechaza InstallDir vacio" {
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            [void][IO.Directory]::CreateDirectory($src)
            Write-TextFile (Join-Path $src "spotlite.exe") "APP-BIN"
            Write-TextFile (Join-Path $src "spotlite-cli.exe") "CLI-BIN"
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", "   ", "-NoIndex", "-NoAutostart", "-NoLaunch")
            $r.Code | Should Not Be 0
        } finally { Remove-Sandbox $sandbox }
    }
}

Describe "Desinstalar Spotlite.cmd (wrapper E2E)" {
    It "E2E: desinstala desde bin con espacios y corchetes, exit 0 y sin errores de cmd" {
        $sandbox = New-Sandbox
        try {
            $bin = Join-Path $sandbox "bin con espacios [x]"
            [void][IO.Directory]::CreateDirectory($bin)
            Copy-Item -LiteralPath $script:Uninstall -Destination (Join-Path $bin "uninstall.ps1")
            Copy-Item -LiteralPath $script:UninstallCmd -Destination (Join-Path $bin "Desinstalar Spotlite.cmd")
            Write-TextFile (Join-Path $bin "spotlite.exe") "x"
            Write-TextFile (Join-Path $bin "spotlite-cli.exe") "x"
            $r = Invoke-WrapperCmd -CmdPath (Join-Path $bin "Desinstalar Spotlite.cmd") -Arguments @("-InstallDir", $bin, "-SkipTask") -WorkingDirectory $bin -Environment @{ NOPAUSE = "1" }
            $r.Code | Should Be 0
            $r.Output | Should Not Match "No se ha encontrado el archivo por lotes"
            $r.Output | Should Not Match "no puede encontrar la ruta"
            $r.Output | Should Not Match "sintaxis de la etiqueta del volumen"
            $r.Output | Should Not Match "siendo utilizado por otro proceso"
            (Test-Path -LiteralPath $bin) | Should Be $false
            (Test-Path -LiteralPath $sandbox -PathType Container) | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }

    It "E2E con -PurgeData conserva keep-me.txt, bin y spotlite y borra solo artefactos propios" {
        $sandbox = New-Sandbox
        try {
            $local = Join-Path $sandbox "LocalAppData"
            $data = Join-Path $local "spotlite"
            $bin = Join-Path $data "bin"
            [void][IO.Directory]::CreateDirectory($bin)
            Copy-Item -LiteralPath $script:Uninstall -Destination (Join-Path $bin "uninstall.ps1")
            Copy-Item -LiteralPath $script:UninstallCmd -Destination (Join-Path $bin "Desinstalar Spotlite.cmd")
            Write-TextFile (Join-Path $bin "spotlite.exe") "x"
            Write-TextFile (Join-Path $bin "spotlite-cli.exe") "x"
            Write-TextFile (Join-Path $bin "keep-me.txt") "keep"
            Write-TextFile (Join-Path $data "index\default.bin") "data"
            Write-TextFile (Join-Path $data "updates\update.zip") "data"
            Write-TextFile (Join-Path $data "frecency.bin") "x"
            Write-TextFile (Join-Path $data "exclusions.json") "{}"
            Write-TextFile (Join-Path $data "exclusions.json.corrupt.123.bak") "{}"
            Write-TextFile (Join-Path $data "commands.txt") "cmd"
            Write-TextFile (Join-Path $data "spotlite.log") "log"
            Write-TextFile (Join-Path $data "spotlite.log.old") "log"
            Write-TextFile (Join-Path $data "whats_new.txt") "news"
            Write-TextFile (Join-Path $data "update_error.txt") "err"
            Write-TextFile (Join-Path $data "foreign.txt") "stay"

            $oldLocal = $env:LOCALAPPDATA
            try {
                $env:LOCALAPPDATA = $local
                $r = Invoke-WrapperCmd -CmdPath (Join-Path $bin "Desinstalar Spotlite.cmd") -Arguments @("-InstallDir", $bin, "-PurgeData", "-SkipTask") -WorkingDirectory $bin -Environment @{ NOPAUSE = "1"; LOCALAPPDATA = $local }
            } finally {
                if ($null -ne $oldLocal) { $env:LOCALAPPDATA = $oldLocal }
            }

            $r.Code | Should Be 0
            $r.Output | Should Not Match "No se ha encontrado el archivo por lotes"
            $r.Output | Should Not Match "no puede encontrar la ruta"
            $r.Output | Should Not Match "sintaxis de la etiqueta del volumen"
            $r.Output | Should Not Match "siendo utilizado por otro proceso"

            (Test-Path -LiteralPath (Join-Path $bin "spotlite.exe")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $bin "spotlite-cli.exe")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $bin "uninstall.ps1")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $bin "Desinstalar Spotlite.cmd")) | Should Be $false

            (Test-Path -LiteralPath (Join-Path $data "index")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $data "updates")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $data "frecency.bin")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $data "exclusions.json")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $data "exclusions.json.corrupt.123.bak")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $data "commands.txt")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $data "spotlite.log")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $data "spotlite.log.old")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $data "whats_new.txt")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $data "update_error.txt")) | Should Be $false

            (Test-Path -LiteralPath (Join-Path $bin "keep-me.txt")) | Should Be $true
            (Read-TextUtf8 (Join-Path $bin "keep-me.txt")) | Should Be "keep"
            (Test-Path -LiteralPath $bin -PathType Container) | Should Be $true
            (Test-Path -LiteralPath $data -PathType Container) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $data "foreign.txt")) | Should Be $true
            (Read-TextUtf8 (Join-Path $data "foreign.txt")) | Should Be "stay"
        } finally { Remove-Sandbox $sandbox }
    }

    It "uninstall.ps1 directo con CWD dentro de InstallDir mueve el CWD y borra la carpeta" {
        $sandbox = New-Sandbox
        try {
            $dir = Join-Path $sandbox "instalacion con espacios [cwd]"
            [void][IO.Directory]::CreateDirectory($dir)
            Write-TextFile (Join-Path $dir "spotlite.exe") "x"
            Write-TextFile (Join-Path $dir "spotlite-cli.exe") "x"
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $dir, "-SkipTask") -WorkingDirectory $dir
            $r.Code | Should Be 0
            $r.Output | Should Match "Directorio actual movido"
            (Test-Path -LiteralPath $dir) | Should Be $false
        } finally { Remove-Sandbox $sandbox }
    }

    It "no autoborra el wrapper fuente si uninstall.ps1 sigue junto a el" {
        $sandbox = New-Sandbox
        try {
            $pkg = Join-Path $sandbox "paquete"
            [void][IO.Directory]::CreateDirectory($pkg)
            Copy-Item -LiteralPath $script:Uninstall -Destination (Join-Path $pkg "uninstall.ps1")
            Copy-Item -LiteralPath $script:UninstallCmd -Destination (Join-Path $pkg "Desinstalar Spotlite.cmd")
            $install = Join-Path $sandbox "instalado"
            [void][IO.Directory]::CreateDirectory($install)
            Write-TextFile (Join-Path $install "spotlite.exe") "x"
            $r = Invoke-WrapperCmd -CmdPath (Join-Path $pkg "Desinstalar Spotlite.cmd") -Arguments @("-InstallDir", $install, "-SkipTask") -WorkingDirectory $pkg -Environment @{ NOPAUSE = "1" }
            $r.Code | Should Be 0
            (Test-Path -LiteralPath (Join-Path $pkg "Desinstalar Spotlite.cmd")) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $pkg "uninstall.ps1")) | Should Be $true
            (Test-Path -LiteralPath $install) | Should Be $false
        } finally { Remove-Sandbox $sandbox }
    }

    It "con -KeepSelfCmd conserva Desinstalar Spotlite.cmd y la carpeta" {
        $sandbox = New-Sandbox
        try {
            Write-TextFile (Join-Path $sandbox "spotlite.exe") "x"
            Write-TextFile (Join-Path $sandbox "Desinstalar Spotlite.cmd") "x"
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $sandbox, "-KeepSelfCmd", "-SkipTask")
            $r.Code | Should Be 0
            (Test-Path -LiteralPath (Join-Path $sandbox "spotlite.exe")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $sandbox "Desinstalar Spotlite.cmd")) | Should Be $true
            (Test-Path -LiteralPath $sandbox -PathType Container) | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }
}

Describe "Invariantes de workflows y scripts" {
    It "release.yml publica con GH_REPO y --repo en el job publish" {
        $release = Read-TextUtf8 $script:ReleaseYml
        $publishIndex = $release.IndexOf("  publish:")
        ($publishIndex -ge 0) | Should Be $true
        $publish = $release.Substring($publishIndex)
        $publish.Contains('GH_REPO: ${{ github.repository }}') | Should Be $true
        $publish.Contains('--repo "$env:GITHUB_REPOSITORY"') | Should Be $true
        $publish.Contains('IsNullOrWhiteSpace($env:GITHUB_REPOSITORY)') | Should Be $true
        ($publish -match 'gh release create[^\n]*--repo') | Should Be $true
    }

    It "ci.yml y release.yml usan Pester con -PassThru y sin -EnableExit" {
        foreach ($path in @($script:CiYml, $script:ReleaseYml)) {
            $text = Read-TextUtf8 $path
            $text.Contains("Invoke-Pester -Script scripts/tests/Scripts.Tests.ps1 -PassThru") | Should Be $true
            $text.Contains('$global:LASTEXITCODE = 0') | Should Be $true
            $text.Contains('shell: powershell') | Should Be $true
            $text | Should Not Match "-EnableExit"
        }
    }

    It "acciones pineadas por SHA, persist-credentials false y contents: write solo en publish" {
        foreach ($path in @($script:CiYml, $script:ReleaseYml)) {
            $text = Read-TextUtf8 $path
            $uses = @([regex]::Matches($text, '(?m)^\s*uses:\s*([^\s#]+)') | ForEach-Object { $_.Groups[1].Value })
            ($uses.Count -gt 0) | Should Be $true
            foreach ($u in $uses) {
                ($u -match '@[0-9a-f]{40}$') | Should Be $true
            }
            $text.Contains("persist-credentials: false") | Should Be $true
        }
        $ci = Read-TextUtf8 $script:CiYml
        ($ci -match "contents:\s*write") | Should Be $false
        ($ci -match "persist-credentials:\s*false") | Should Be $true

        $release = Read-TextUtf8 $script:ReleaseYml
        $writePattern = "(?m)^[ \t]*contents:[ \t]*write[ \t]*\r?$"
        ([regex]::Matches($release, $writePattern)).Count | Should Be 1
        $buildIndex = $release.IndexOf("  build:")
        $publishIndex = $release.IndexOf("  publish:")
        ($buildIndex -ge 0) | Should Be $true
        ($publishIndex -gt $buildIndex) | Should Be $true
        $buildSection = $release.Substring($buildIndex, $publishIndex - $buildIndex)
        ($buildSection -match $writePattern) | Should Be $false
        $publishSection = $release.Substring($publishIndex)
        ([regex]::Matches($publishSection, $writePattern)).Count | Should Be 1
        ($release -match "persist-credentials:\s*false") | Should Be $true
    }

    It "install.ps1 inicia spotlite.exe fuera del bloque de tarea y respeta -NoLaunch" {
        $installText = Read-TextUtf8 (Join-Path $script:ScriptsDir "install.ps1")
        $installText.Contains('-not $NoLaunch') | Should Be $true
        $installText.Contains('$uninstallPath = Join-Path $installFull "uninstall.ps1"') | Should Be $true
        $releaseText = Read-TextUtf8 $script:InstallRelease
        $releaseText.Contains('$uninstallPath = Join-Path $installFull "uninstall.ps1"') | Should Be $true
    }
}
