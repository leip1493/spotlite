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
$script:BuildSetup = Join-Path $script:ScriptsDir "build-setup-exe.ps1"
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

function Get-WorkspaceVersion {
    $inWorkspace = $false
    foreach ($line in [IO.File]::ReadAllLines($script:CargoToml)) {
        $trim = $line.Trim()
        if ($trim -eq "[workspace.package]") { $inWorkspace = $true; continue }
        if ($inWorkspace -and $trim -match '^\[.+\]$') { $inWorkspace = $false }
        if ($inWorkspace -and $trim -match '^version\s*=\s*"([^"]+)"') { return $Matches[1] }
    }
    throw "No se encontro [workspace.package] version en Cargo.toml"
}

function New-FakeInstallSource {
    param([string]$Path, [switch]$WithoutUninstaller)
    [void][IO.Directory]::CreateDirectory($Path)
    Write-TextFile (Join-Path $Path "spotlite.exe") "APP-BIN"
    Write-TextFile (Join-Path $Path "spotlite-cli.exe") "CLI-BIN"
    if (-not $WithoutUninstaller) {
        Write-TextFile (Join-Path $Path "uninstall.ps1") "UNINSTALL-SCRIPT"
        Write-TextFile (Join-Path $Path "Desinstalar Spotlite.cmd") "CMD-SCRIPT"
    }
}

function Get-DebugBinaryPaths {
    $app = Join-Path $script:RepoRoot "target\debug\spotlite.exe"
    $cli = Join-Path $script:RepoRoot "target\debug\spotlite-cli.exe"
    if (-not (Test-Path -LiteralPath $app -PathType Leaf) -or -not (Test-Path -LiteralPath $cli -PathType Leaf)) {
        $build = Invoke-ProcessFile -FilePath "cargo" -Arguments "build -p spotlite-app -p spotlite-cli" -WorkingDirectory $script:RepoRoot
        if ($build.Code -ne 0) { throw "No se pudieron compilar los binarios debug: $($build.Output)" }
    }
    if (-not (Test-Path -LiteralPath $app -PathType Leaf) -or -not (Test-Path -LiteralPath $cli -PathType Leaf)) {
        throw "No se encontraron target/debug/spotlite.exe y spotlite-cli.exe"
    }
    return @{ App = $app; Cli = $cli }
}

function New-TestShortcut {
    param([string]$LinkPath, [string]$TargetPath)
    $parent = Split-Path -Parent $LinkPath
    if (-not [IO.Directory]::Exists($parent)) { [void][IO.Directory]::CreateDirectory($parent) }
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $null
    try {
        $shortcut = $shell.CreateShortcut($LinkPath)
        $shortcut.TargetPath = $TargetPath
        $shortcut.Save()
    } finally {
        if ($null -ne $shortcut) { try { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shortcut) } catch { } }
        if ($null -ne $shell) { try { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell) } catch { } }
    }
}

function New-TestJunction {
    param([string]$LinkPath, [string]$TargetPath)
    $parent = Split-Path -Parent $LinkPath
    if (-not [IO.Directory]::Exists($parent)) { [void][IO.Directory]::CreateDirectory($parent) }
    New-Item -ItemType Junction -Path $LinkPath -Target $TargetPath -ErrorAction Stop | Out-Null
}

function Remove-TestJunction {
    param([string]$LinkPath)
    try {
        if (Test-Path -LiteralPath $LinkPath) {
            $item = Get-Item -LiteralPath $LinkPath -Force -ErrorAction Stop
            if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
                [IO.Directory]::Delete($LinkPath)
            }
        }
    } catch { }
}

function Get-CscPathForTests {
    $cands = @(
        (Join-Path $env:WINDIR "Microsoft.NET\Framework64\v4.0.30319\csc.exe"),
        (Join-Path $env:WINDIR "Microsoft.NET\Framework\v4.0.30319\csc.exe")
    )
    foreach ($c in $cands) { if (Test-Path -LiteralPath $c -PathType Leaf) { return $c } }
    throw "No se encontró csc.exe para compilar stubs de prueba"
}

function New-CliProgressStub {
    param([string]$ExePath)
    $cs = @'
using System;
using System.Text;
class Stub {
    static int Main(string[] args) {
        Console.OutputEncoding = new UTF8Encoding(false);
        Console.WriteLine("[PROGRESS] phase=scan root=C:\\docs dirs=2 entries=3 excluded=0 current=C:\\docs\\sub");
        Console.WriteLine("[PROGRESS] phase=apps");
        Console.WriteLine("[PROGRESS] phase=write entries=3");
        Console.WriteLine("[PROGRESS] phase=done entries=3 apps=1 excluded=0 ms=1200");
        Console.WriteLine("indexed 3 entries (1 apps, 0 excluded, 0 errors) in 1200 ms -> stub.bin");
        return 0;
    }
}
'@
    $src = "$ExePath.cs"
    [IO.File]::WriteAllText($src, $cs, (New-Object System.Text.UTF8Encoding($false)))
    $r = Invoke-ProcessFile -FilePath (Get-CscPathForTests) -Arguments ("/nologo /target:exe /out:" + (ConvertTo-ArgQuoted $ExePath) + " " + (ConvertTo-ArgQuoted $src))
    if ($r.Code -ne 0 -or -not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
        throw "No se pudo compilar stub de CLI: $($r.Output)"
    }
}

function Build-SetupExeForTest {
    param([string]$Directory)
    $out = Join-Path $Directory "SpotliteSetup.exe"
    $r = Invoke-ScriptFile $script:BuildSetup @("-OutPath", $out)
    if ($r.Code -ne 0 -or -not (Test-Path -LiteralPath $out -PathType Leaf)) {
        throw "No se pudo compilar SpotliteSetup.exe: $($r.Output)"
    }
    return $out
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
        ($names -contains "installer-wizard.ps1") | Should Be $true
        ($names -contains "build-setup-exe.ps1") | Should Be $true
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

    It "solo borra accesos directos dentro de carpetas permitidas que apuntan a spotlite.exe" {
        $sandbox = New-Sandbox
        try {
            $install = Join-Path $sandbox "install"
            [void][IO.Directory]::CreateDirectory($install)
            Write-TextFile (Join-Path $install "spotlite.exe") "x"
            $allowed = Join-Path $sandbox "Programs"
            $outside = Join-Path $sandbox "Outside"
            [void][IO.Directory]::CreateDirectory($allowed)
            [void][IO.Directory]::CreateDirectory($outside)
            $legit = Join-Path $allowed "Spotlite.lnk"
            $foreign = Join-Path $allowed "Ajeno.lnk"
            $outLink = Join-Path $outside "Fuera.lnk"
            New-TestShortcut -LinkPath $legit -TargetPath (Join-Path $install "spotlite.exe")
            New-TestShortcut -LinkPath $foreign -TargetPath (Join-Path $env:SystemRoot "System32\cmd.exe")
            New-TestShortcut -LinkPath $outLink -TargetPath (Join-Path $install "spotlite.exe")
            Write-TextFile (Join-Path $install "shortcuts.txt") (($legit, $foreign, $outLink) -join "`r`n")
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $install, "-SkipTask") -Environment @{ SPOTLITE_TEST_SHORTCUT_ROOTS = $allowed }
            $r.Code | Should Be 0
            (Test-Path -LiteralPath $legit) | Should Be $false
            (Test-Path -LiteralPath $foreign) | Should Be $true
            (Test-Path -LiteralPath $outLink) | Should Be $true
            $r.Output | Should Match "No se borra el acceso directo"
        } finally { Remove-Sandbox $sandbox }
    }

    It "conserva data-dir.txt si la purga falla por un archivo bloqueado" {
        $sandbox = New-Sandbox
        try {
            $local = Join-Path $sandbox "local"
            $data = Join-Path $sandbox "datos"
            $install = Join-Path $sandbox "bin"
            [void][IO.Directory]::CreateDirectory((Join-Path $local "spotlite"))
            [void][IO.Directory]::CreateDirectory((Join-Path $data "index"))
            [void][IO.Directory]::CreateDirectory($install)
            $pointer = Join-Path $local "spotlite\data-dir.txt"
            Write-TextFile $pointer ([IO.Path]::GetFullPath($data))
            $locked = Join-Path $data "index\default.bin"
            Write-TextFile $locked "data"
            Write-TextFile (Join-Path $install "spotlite.exe") "x"
            $fs = [IO.File]::Open($locked, [IO.FileMode]::Open, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
            try {
                $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $install, "-PurgeData", "-SkipTask") -Environment @{ LOCALAPPDATA = $local }
                $r.Code | Should Not Be 0
                (Test-Path -LiteralPath $pointer -PathType Leaf) | Should Be $true
            } finally {
                $fs.Dispose()
            }
        } finally { Remove-Sandbox $sandbox }
    }

    It "rechaza DataDir/InstallDir dentro de una junction sin borrar nada" {
        $sandbox = New-Sandbox
        $link = Join-Path $sandbox "enlace"
        try {
            $local = Join-Path $sandbox "local"
            $default = Join-Path $local "spotlite"
            $target = Join-Path $sandbox "perfil"
            $install = Join-Path $sandbox "bin"
            [void][IO.Directory]::CreateDirectory($default)
            [void][IO.Directory]::CreateDirectory($target)
            [void][IO.Directory]::CreateDirectory($install)
            Write-TextFile (Join-Path $target "keep-me.txt") "keep"
            New-TestJunction -LinkPath $link -TargetPath $target
            Write-TextFile (Join-Path $default "data-dir.txt") (Join-Path $link "datos")
            Write-TextFile (Join-Path $install "spotlite.exe") "x"
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $install, "-PurgeData", "-SkipTask") -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Not Be 0
            (Test-Path -LiteralPath (Join-Path $target "keep-me.txt")) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $default "data-dir.txt")) | Should Be $true
        } finally {
            Remove-TestJunction -LinkPath $link
            Remove-Sandbox $sandbox
        }
    }

    It "ignora data-dir.txt con ruta drive-relative C:datos al purgar" {
        $sandbox = New-Sandbox
        try {
            $local = Join-Path $sandbox "local"
            $default = Join-Path $local "spotlite"
            $install = Join-Path $sandbox "bin"
            [void][IO.Directory]::CreateDirectory($default)
            [void][IO.Directory]::CreateDirectory($install)
            [void][IO.Directory]::CreateDirectory((Join-Path $sandbox "datos\index"))
            Write-TextFile (Join-Path $sandbox "datos\index\default.bin") "keep"
            Write-TextFile (Join-Path $default "data-dir.txt") "C:datos"
            Write-TextFile (Join-Path $install "spotlite.exe") "x"
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $install, "-PurgeData", "-SkipTask") -WorkingDirectory $sandbox -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Be 0
            (Test-Path -LiteralPath (Join-Path $sandbox "datos\index\default.bin")) | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }

    It "no borra un .lnk alcanzado por una junction dentro de una raíz permitida" {
        $sandbox = New-Sandbox
        $linkRoot = Join-Path $sandbox "Programs\Enlace"
        try {
            $install = Join-Path $sandbox "bin"
            [void][IO.Directory]::CreateDirectory($install)
            Write-TextFile (Join-Path $install "spotlite.exe") "x"
            $allowed = Join-Path $sandbox "Programs"
            $outside = Join-Path $sandbox "Outside"
            [void][IO.Directory]::CreateDirectory($allowed)
            [void][IO.Directory]::CreateDirectory($outside)
            New-TestJunction -LinkPath $linkRoot -TargetPath $outside
            $lnk = Join-Path $linkRoot "Legitimo.lnk"
            New-TestShortcut -LinkPath $lnk -TargetPath (Join-Path $install "spotlite.exe")
            Write-TextFile (Join-Path $install "shortcuts.txt") $lnk
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $install, "-SkipTask") -Environment @{ SPOTLITE_TEST_SHORTCUT_ROOTS = $allowed }
            $r.Code | Should Be 0
            (Test-Path -LiteralPath (Join-Path $outside "Legitimo.lnk")) | Should Be $true
            $r.Output | Should Match "No se borra|reparse"
        } finally {
            Remove-TestJunction -LinkPath $linkRoot
            Remove-Sandbox $sandbox
        }
    }

    It "rechaza un DataDir protegido apuntado por data-dir.txt sin borrar nada" {
        $sandbox = New-Sandbox
        try {
            $local = Join-Path $sandbox "local"
            $default = Join-Path $local "spotlite"
            $install = Join-Path $sandbox "bin"
            [void][IO.Directory]::CreateDirectory($default)
            [void][IO.Directory]::CreateDirectory($install)
            Write-TextFile (Join-Path $local "foreign.txt") "keep"
            Write-TextFile (Join-Path $default "data-dir.txt") ([IO.Path]::GetFullPath($local))
            Write-TextFile (Join-Path $install "spotlite.exe") "x"
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $install, "-PurgeData", "-SkipTask") -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Not Be 0
            (Test-Path -LiteralPath (Join-Path $local "foreign.txt")) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $default "data-dir.txt")) | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }

    It "deja uninstall.ps1 al final (si un binario esta bloqueado sigue disponible)" {
        $sandbox = New-Sandbox
        try {
            $install = Join-Path $sandbox "bin"
            [void][IO.Directory]::CreateDirectory($install)
            Write-TextFile (Join-Path $install "spotlite.exe") "x"
            $cli = Join-Path $install "spotlite-cli.exe"
            Write-TextFile $cli "x"
            Write-TextFile (Join-Path $install "uninstall.ps1") "x"
            $fs = [IO.File]::Open($cli, [IO.FileMode]::Open, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
            try {
                $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $install, "-SkipTask")
                $r.Code | Should Not Be 0
                (Test-Path -LiteralPath (Join-Path $install "spotlite.exe")) | Should Be $false
                (Test-Path -LiteralPath (Join-Path $install "uninstall.ps1")) | Should Be $true
            } finally {
                $fs.Dispose()
            }
        } finally { Remove-Sandbox $sandbox }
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
            $local = Join-Path $sandbox "local"
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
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
            $local = Join-Path $sandbox "local"
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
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
            $local = Join-Path $sandbox "local"
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", "C:\", "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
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
            $local = Join-Path $sandbox "local"
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", "   ", "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Not Be 0
        } finally { Remove-Sandbox $sandbox }
    }

    It "con ConfigFile clasifica extraExcludes legado: .git va a extra_dirs y .zip a extra_suffixes" {
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            [void][IO.Directory]::CreateDirectory($src)
            Write-TextFile (Join-Path $src "spotlite.exe") "APP-BIN"
            Write-TextFile (Join-Path $src "spotlite-cli.exe") "CLI-BIN"
            $root1 = Join-Path $sandbox "docs"
            $root2 = Join-Path $sandbox "extra"
            [void][IO.Directory]::CreateDirectory($root1)
            [void][IO.Directory]::CreateDirectory($root2)
            $local = Join-Path $sandbox "local"
            $dest = Join-Path $sandbox "bin"
            $data = Join-Path $sandbox "datos personalizados"
            $cfgPath = Join-Path $sandbox "setup.json"
            $config = @{
                roots = @($root1, $root2)
                installDir = $dest
                dataDir = $data
                exclusions = @{ mode = "custom"; custom = @{ build = $true; deps = $false; temp = $true; bins = $false }; extraExcludes = @(".git", ".zip") }
                options = @{ autostart = $false; launch = $false; startMenu = $false; desktop = $false }
            }
            Write-TextFile $cfgPath ($config | ConvertTo-Json -Depth 6)
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-ConfigFile", $cfgPath, "-NoIndex", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Be 0
            $pointer = Join-Path $local "spotlite\data-dir.txt"
            (Test-Path -LiteralPath $pointer -PathType Leaf) | Should Be $true
            (Read-TextUtf8 $pointer) | Should Be ([IO.Path]::GetFullPath($data).TrimEnd([char]'\'))
            $excl = Get-Content -LiteralPath (Join-Path $data "exclusions.json") -Raw -Encoding UTF8 | ConvertFrom-Json
            $excl.version | Should Be 1
            (@($excl.disabled) -join ",") | Should Be "deps,bins"
            (@($excl.extra_dirs) -join ",") | Should Be ".git"
            (@($excl.extra_suffixes) -join ",") | Should Be ".zip"
        } finally { Remove-Sandbox $sandbox }
    }

    It "rechaza InstallDir y DataDir dentro de una junction (ReparsePoint)" {
        $sandbox = New-Sandbox
        $link = Join-Path $sandbox "enlace"
        try {
            $src = Join-Path $sandbox "origen"
            New-FakeInstallSource -Path $src
            $local = Join-Path $sandbox "local"
            $target = Join-Path $sandbox "perfil"
            [void][IO.Directory]::CreateDirectory($target)
            Write-TextFile (Join-Path $target "keep-me.txt") "keep"
            New-TestJunction -LinkPath $link -TargetPath $target
            $r1 = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", (Join-Path $link "bin"), "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r1.Code | Should Not Be 0
            $r2 = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", (Join-Path $sandbox "dest"), "-DataDir", (Join-Path $link "datos"), "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r2.Code | Should Not Be 0
            (Test-Path -LiteralPath (Join-Path $target "keep-me.txt")) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $target "bin")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $target "datos")) | Should Be $false
        } finally {
            Remove-TestJunction -LinkPath $link
            Remove-Sandbox $sandbox
        }
    }

    It "conserva data-dir.txt custom al reinstalar y lo quita solo con default explicito" {
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            New-FakeInstallSource -Path $src
            $local = Join-Path $sandbox "local"
            $defaultData = Join-Path $local "spotlite"
            $customData = Join-Path $sandbox "datos-custom"
            $dest = Join-Path $sandbox "bin"
            $pointer = Join-Path $defaultData "data-dir.txt"
            $r1 = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-DataDir", $customData, "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r1.Code | Should Be 0
            (Test-Path -LiteralPath $pointer -PathType Leaf) | Should Be $true
            $r2 = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r2.Code | Should Be 0
            (Test-Path -LiteralPath $pointer -PathType Leaf) | Should Be $true
            ((Get-Content -LiteralPath $pointer -Raw -Encoding UTF8).Trim() -ieq [IO.Path]::GetFullPath($customData)) | Should Be $true
            $r3 = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-DataDir", $defaultData, "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r3.Code | Should Be 0
            (Test-Path -LiteralPath $pointer) | Should Be $false
        } finally { Remove-Sandbox $sandbox }
    }

    It "elimina accesos directos propios desmarcados al reinstalar" {
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            New-FakeInstallSource -Path $src
            $local = Join-Path $sandbox "local"
            $dest = Join-Path $sandbox "bin"
            $allowed = Join-Path $sandbox "Programs"
            [void][IO.Directory]::CreateDirectory($allowed)
            $envMap = @{ LOCALAPPDATA = $local; SPOTLITE_TEST_SHORTCUT_ROOTS = $allowed }
            $r1 = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-StartMenuShortcut", "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment $envMap
            $r1.Code | Should Be 0
            $listPath = Join-Path $dest "shortcuts.txt"
            $previous = @(Get-Content -LiteralPath $listPath -Encoding UTF8 | Where-Object { $_.Trim() })
            $previous.Count | Should Be 1
            $oldLink = $previous[0].Trim()
            (Test-Path -LiteralPath $oldLink -PathType Leaf) | Should Be $true
            $r2 = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment $envMap
            $r2.Code | Should Be 0
            (Test-Path -LiteralPath $oldLink) | Should Be $false
            if (Test-Path -LiteralPath $listPath) {
                (Get-Content -LiteralPath $listPath -Raw -Encoding UTF8) | Should Not Match "Spotlite\.lnk"
            }
        } finally { Remove-Sandbox $sandbox }
    }

    It "escribe [STAGE] en StageLogPath como UTF-8 valido sin BOM" {
        $bins = Get-DebugBinaryPaths
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            [void][IO.Directory]::CreateDirectory($src)
            Copy-Item -LiteralPath $bins.App -Destination (Join-Path $src "spotlite.exe")
            Copy-Item -LiteralPath $bins.Cli -Destination (Join-Path $src "spotlite-cli.exe")
            $root = Join-Path $sandbox "root"
            [void][IO.Directory]::CreateDirectory($root)
            Write-TextFile (Join-Path $root "doc-stage.txt") "x"
            $local = Join-Path $sandbox "local"
            $dest = Join-Path $sandbox "bin"
            $data = Join-Path $sandbox "datos"
            $stageLog = Join-Path $sandbox "stage.log"
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-DataDir", $data, "-Roots", $root, "-StageLogPath", $stageLog, "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Be 0
            $bytes = [IO.File]::ReadAllBytes($stageLog)
            ($bytes.Length -gt 0) | Should Be $true
            ($bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF) | Should Be $false
            $encoding = New-Object System.Text.UTF8Encoding($false, $true)
            $text = $encoding.GetString($bytes)
            $text | Should Match "\[STAGE\] Creando el índice de búsqueda\.\.\."
            $text | Should Match "\[STAGE\] Instalación completada\."
            $matched = @($text -split "`r?`n" | Where-Object { $_ -match '^\s*\[STAGE\]\s*(.+?)\s*$' })
            ($matched.Count -gt 0) | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }

    It "clasifica extraExcludes legado por prefijo, barra, ocultas conocidas y extension" {
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            New-FakeInstallSource -Path $src
            $root = Join-Path $sandbox "root"
            [void][IO.Directory]::CreateDirectory($root)
            $local = Join-Path $sandbox "local"
            $dest = Join-Path $sandbox "bin"
            $data = Join-Path $sandbox "datos"
            $cfgPath = Join-Path $sandbox "setup.json"
            $config = @{
                roots = @($root)
                installDir = $dest
                dataDir = $data
                exclusions = @{
                    mode = "custom"
                    custom = @{ build = $true; deps = $true; temp = $true; bins = $true }
                    extraExcludes = @("dir:node_modules", "ext:zip", "temporal/", ".git", ".zip", "carpetaNormal")
                }
                options = @{ autostart = $false; launch = $false; startMenu = $false; desktop = $false }
            }
            Write-TextFile $cfgPath ($config | ConvertTo-Json -Depth 8)
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-ConfigFile", $cfgPath, "-NoIndex", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Be 0
            $excl = Get-Content -LiteralPath (Join-Path $data "exclusions.json") -Raw -Encoding UTF8 | ConvertFrom-Json
            $dirs = @($excl.extra_dirs)
            $dirs.Count | Should Be 4
            ($dirs -contains "node_modules") | Should Be $true
            ($dirs -contains "temporal") | Should Be $true
            ($dirs -contains ".git") | Should Be $true
            ($dirs -contains "carpetaNormal") | Should Be $true
            $suffixes = @($excl.extra_suffixes)
            $suffixes.Count | Should Be 1
            ($suffixes -contains ".zip") | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }

    It "copias desinstaladores desde PSScriptRoot cuando SourceDir solo tiene binarios" {
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            New-FakeInstallSource -Path $src -WithoutUninstaller
            $dest = Join-Path $sandbox "dest"
            $local = Join-Path $sandbox "local"
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Be 0
            (Test-Path -LiteralPath (Join-Path $dest "uninstall.ps1") -PathType Leaf) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $dest "Desinstalar Spotlite.cmd") -PathType Leaf) | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }

    It "excluye de verdad .git, extensiones y rutas con comas configuradas por ConfigFile" {
        $bins = Get-DebugBinaryPaths
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            [void][IO.Directory]::CreateDirectory($src)
            Copy-Item -LiteralPath $bins.App -Destination (Join-Path $src "spotlite.exe")
            Copy-Item -LiteralPath $bins.Cli -Destination (Join-Path $src "spotlite-cli.exe")
            $root = Join-Path $sandbox "proyectos, 2026"
            [void][IO.Directory]::CreateDirectory((Join-Path $root "repo\.git"))
            [void][IO.Directory]::CreateDirectory((Join-Path $root "carpeta, rara"))
            Write-TextFile (Join-Path $root "doc-visible-xyz.txt") "visible"
            Write-TextFile (Join-Path $root "repo\.git\archivo-oculto-xyz.txt") "git"
            Write-TextFile (Join-Path $root "notas-ocultas-xyz.zip") "zip"
            Write-TextFile (Join-Path $root "carpeta, rara\raro-oculto-xyz.txt") "raro"
            $local = Join-Path $sandbox "local"
            $dest = Join-Path $sandbox "bin"
            $data = Join-Path $sandbox "datos"
            $cfgPath = Join-Path $sandbox "setup.json"
            $config = @{
                roots = @($root)
                installDir = $dest
                dataDir = $data
                exclusions = @{
                    mode = "custom"
                    custom = @{ build = $true; deps = $true; temp = $true; bins = $true }
                    extraDirs = @("carpeta, rara", ".git")
                    extraSuffixes = @(".zip")
                }
                options = @{ autostart = $false; launch = $false; startMenu = $false; desktop = $false }
            }
            Write-TextFile $cfgPath ($config | ConvertTo-Json -Depth 8)
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-ConfigFile", $cfgPath) -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Be 0
            $excl = Get-Content -LiteralPath (Join-Path $data "exclusions.json") -Raw -Encoding UTF8 | ConvertFrom-Json
            (@($excl.extra_dirs) -join "|") | Should Be "carpeta, rara|.git"
            (@($excl.extra_suffixes) -join "|") | Should Be ".zip"
            $snapshot = Join-Path $data "index\default.bin"
            (Test-Path -LiteralPath $snapshot -PathType Leaf) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $dest "uninstall.ps1") -PathType Leaf) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $dest "Desinstalar Spotlite.cmd") -PathType Leaf) | Should Be $true
            $cli = Join-Path $dest "spotlite-cli.exe"
            $visible = Invoke-ProcessFile -FilePath $cli -Arguments "search --snapshot `"$snapshot`" doc-visible-xyz"
            $visible.Code | Should Be 0
            $visible.Output | Should Match "doc-visible-xyz"
            $hiddenGit = Invoke-ProcessFile -FilePath $cli -Arguments "search --snapshot `"$snapshot`" archivo-oculto-xyz"
            $hiddenGit.Output | Should Not Match "archivo-oculto-xyz"
            $hiddenZip = Invoke-ProcessFile -FilePath $cli -Arguments "search --snapshot `"$snapshot`" notas-ocultas-xyz"
            $hiddenZip.Output | Should Not Match "notas-ocultas-xyz"
            $hiddenRare = Invoke-ProcessFile -FilePath $cli -Arguments "search --snapshot `"$snapshot`" raro-oculto-xyz"
            $hiddenRare.Output | Should Not Match "raro-oculto-xyz"
        } finally { Remove-Sandbox $sandbox }
    }

    It "rechaza DataDir protegido o igual a InstallDir: <Label>" -TestCases @(
        @{ Label = "USERPROFILE"; Kind = "USERPROFILE" },
        @{ Label = "LOCALAPPDATA"; Kind = "LOCALAPPDATA" },
        @{ Label = "WINDIR"; Kind = "WINDIR" },
        @{ Label = "Documents"; Kind = "Documents" },
        @{ Label = "InstallDir"; Kind = "InstallDir" },
        @{ Label = "vacio"; Kind = "Empty" }
    ) {
        param($Label, $Kind)
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "origen"
            New-FakeInstallSource -Path $src
            $local = Join-Path $sandbox "local"
            $dest = Join-Path $sandbox "bin"
            $dataDir = switch ($Kind) {
                "USERPROFILE" { $env:USERPROFILE }
                "LOCALAPPDATA" { $local }
                "WINDIR" { $env:WINDIR }
                "Documents" { [Environment]::GetFolderPath("MyDocuments") }
                "InstallDir" { $dest }
                default { "   " }
            }
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-DataDir", $dataDir, "-NoIndex", "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Not Be 0
        } finally { Remove-Sandbox $sandbox }
    }
}

Describe "build-setup-exe.ps1" {
    It "compila SpotliteSetup.exe con 4 recursos embebidos y la version de Cargo.toml" {
        $sandbox = New-Sandbox
        try {
            $out = Build-SetupExeForTest -Directory $sandbox
            (Test-Path -LiteralPath $out -PathType Leaf) | Should Be $true
            ((Get-Item -LiteralPath $out).Length -gt 50000) | Should Be $true
            $bytes = [IO.File]::ReadAllBytes($out)
            $assembly = [Reflection.Assembly]::Load($bytes)
            $resources = @($assembly.GetManifestResourceNames() | Sort-Object)
            ($resources -join ",") | Should Be "release.ps1,spotlite.png,uninstall.cmd,uninstall.ps1,uninstaller-wizard.ps1,wizard.ps1"
            $version = [Diagnostics.FileVersionInfo]::GetVersionInfo($out).ProductVersion
            $version | Should Be (Get-WorkspaceVersion)
            Add-Type -AssemblyName System.Drawing -ErrorAction SilentlyContinue
            $icon = [System.Drawing.Icon]::ExtractAssociatedIcon($out)
            ($null -ne $icon) | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }

    It "SpotliteSetup.exe sin binarios sale con codigo distinto de 0 y deja log UTF-8" {
        $sandbox = New-Sandbox
        try {
            $appDir = Join-Path $sandbox "app"
            [void][IO.Directory]::CreateDirectory($appDir)
            $tempDir = Join-Path $sandbox "temp"
            [void][IO.Directory]::CreateDirectory($tempDir)
            $built = Build-SetupExeForTest -Directory $sandbox
            $exe = Join-Path $appDir "SpotliteSetup.exe"
            Copy-Item -LiteralPath $built -Destination $exe
            $r = Invoke-ProcessFile -FilePath $exe -Arguments "" -WorkingDirectory $appDir -Environment @{ SPOTLITE_SETUP_QUIET = "1"; TEMP = $tempDir; TMP = $tempDir }
            $r.Code | Should Not Be 0
            $log = Join-Path $tempDir "SpotliteSetup.log"
            (Test-Path -LiteralPath $log -PathType Leaf) | Should Be $true
            (Test-HasUtf8Bom $log) | Should Be $false
            (Read-TextUtf8 $log) | Should Match "No se encontraron"
        } finally { Remove-Sandbox $sandbox }
    }

    It "SpotliteSetup.exe propaga -Version 9.8.7 al wizard en modo embebido" {
        $bins = Get-DebugBinaryPaths
        $sandbox = New-Sandbox
        try {
            $appDir = Join-Path $sandbox "app"
            [void][IO.Directory]::CreateDirectory($appDir)
            $tempDir = Join-Path $sandbox "temp"
            [void][IO.Directory]::CreateDirectory($tempDir)
            $setup = Join-Path $sandbox "SpotliteSetup.exe"
            $build = Invoke-ScriptFile $script:BuildSetup @("-OutPath", $setup, "-Version", "9.8.7")
            $build.Code | Should Be 0
            Copy-Item -LiteralPath $setup -Destination (Join-Path $appDir "SpotliteSetup.exe")
            Copy-Item -LiteralPath $bins.App -Destination (Join-Path $appDir "spotlite.exe")
            Copy-Item -LiteralPath $bins.Cli -Destination (Join-Path $appDir "spotlite-cli.exe")
            $probe = Join-Path $sandbox "version-probe.txt"
            $args = "-VersionProbePath " + (ConvertTo-ArgQuoted $probe) + " -SmokeTest"
            $r = Invoke-ProcessFile -FilePath (Join-Path $appDir "SpotliteSetup.exe") -Arguments $args -WorkingDirectory $appDir -Environment @{ SPOTLITE_SETUP_QUIET = "1"; TEMP = $tempDir; TMP = $tempDir }
            $r.Code | Should Be 0
            (Read-TextUtf8 $probe).Trim() | Should Be "9.8.7"
        } finally { Remove-Sandbox $sandbox }
    }

    It "SpotliteSetup.exe aislado con binarios reales instala, copia desinstaladores y excluye .git" {
        $bins = Get-DebugBinaryPaths
        $sandbox = New-Sandbox
        try {
            $appDir = Join-Path $sandbox "app"
            [void][IO.Directory]::CreateDirectory($appDir)
            $tempDir = Join-Path $sandbox "temp"
            [void][IO.Directory]::CreateDirectory($tempDir)
            $built = Build-SetupExeForTest -Directory $sandbox
            $setup = Join-Path $appDir "SpotliteSetup.exe"
            Copy-Item -LiteralPath $built -Destination $setup
            Copy-Item -LiteralPath $bins.App -Destination (Join-Path $appDir "spotlite.exe")
            Copy-Item -LiteralPath $bins.Cli -Destination (Join-Path $appDir "spotlite-cli.exe")
            $root = Join-Path $sandbox "proyectos, setup"
            [void][IO.Directory]::CreateDirectory((Join-Path $root "repo\.git"))
            Write-TextFile (Join-Path $root "doc-setup-xyz.txt") "visible"
            Write-TextFile (Join-Path $root "repo\.git\oculto-setup-xyz.txt") "git"
            $dest = Join-Path $sandbox "bin"
            $data = Join-Path $sandbox "data"
            $local = Join-Path $sandbox "local"
            $cfgPath = Join-Path $sandbox "setup.json"
            $config = @{
                roots = @($root)
                installDir = $dest
                dataDir = $data
                exclusions = @{ mode = "balanced"; custom = @{ build = $true; deps = $true; temp = $true; bins = $true }; extraDirs = @(".git"); extraSuffixes = @() }
                options = @{ autostart = $false; launch = $false; startMenu = $false; desktop = $false }
            }
            Write-TextFile $cfgPath ($config | ConvertTo-Json -Depth 8)
            $r = Invoke-ProcessFile -FilePath $setup -Arguments ("-SmokeInstallConfig " + (ConvertTo-ArgQuoted $cfgPath)) -WorkingDirectory $appDir -Environment @{ SPOTLITE_SETUP_QUIET = "1"; LOCALAPPDATA = $local; TEMP = $tempDir; TMP = $tempDir }
            $r.Code | Should Be 0
            (Test-Path -LiteralPath (Join-Path $dest "spotlite.exe") -PathType Leaf) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $dest "spotlite-cli.exe") -PathType Leaf) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $dest "uninstall.ps1") -PathType Leaf) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $dest "Desinstalar Spotlite.cmd") -PathType Leaf) | Should Be $true
            $snapshot = Join-Path $data "index\default.bin"
            (Test-Path -LiteralPath $snapshot -PathType Leaf) | Should Be $true
            $cli = Join-Path $dest "spotlite-cli.exe"
            $visible = Invoke-ProcessFile -FilePath $cli -Arguments "search --snapshot `"$snapshot`" doc-setup-xyz"
            $visible.Output | Should Match "doc-setup-xyz"
            $hidden = Invoke-ProcessFile -FilePath $cli -Arguments "search --snapshot `"$snapshot`" oculto-setup-xyz"
            $hidden.Output | Should Not Match "oculto-setup-xyz"
        } finally { Remove-Sandbox $sandbox }
    }
}

Describe "installer-wizard.ps1" {
    It "contiene el contrato VS22 (sin Add_Click apilados, tildes y extras separados)" {
        $text = Read-TextUtf8 (Join-Path $script:ScriptsDir "installer-wizard.ps1")
        $text.Contains('$script:InstallFailed = $true') | Should Be $true
        ($text -match '\$back\.Add_Click') | Should Be $false
        ($text -match '\$next\.Add_Click') | Should Be $false
        $text.Contains("¿Dónde quieres buscar?") | Should Be $true
        $text.Contains("¿Qué prefieres dejar fuera?") | Should Be $true
        $text.Contains("INSTALACIÓN COMPLETADA") | Should Be $true
        $text.Contains("INSTALACION COMPLETADA") | Should Be $false
        $text.Contains("Se instalará en") | Should Be $true
        $text.Contains("Sí, al iniciar sesión") | Should Be $true
        $text.Contains("responderá") | Should Be $true
        $text.Contains("extraDirs") | Should Be $true
        $text.Contains("extraSuffixes") | Should Be $true
        $text.Contains("STAGE") | Should Be $true
        $text.Contains("Add_Closing") | Should Be $true
        $text.Contains("Stop-InstallProcess") | Should Be $true
        $text.Contains("Set-ProgressWidth") | Should Be $true
    }

    It "refresca Resumen al entrar al paso 4 y Pantalla Final al paso 6" {
        $sandbox = New-Sandbox
        try {
            $probe = Join-Path $sandbox "summary-probe.txt"
            $wizard = Join-Path $script:ScriptsDir "installer-wizard.ps1"
            $r = Invoke-ProcessFile -FilePath $script:PsExe -Arguments ("-NoProfile -ExecutionPolicy Bypass -STA -File " + (ConvertTo-ArgQuoted $wizard) + " -SmokeSummaryProbe " + (ConvertTo-ArgQuoted $probe)) -WorkingDirectory $script:RepoRoot
            $r.Code | Should Be 0
            $text = Read-TextUtf8 $probe
            $summaryPart = $text.Substring(0, $text.IndexOf("DONE"))
            $donePart = $text.Substring($text.IndexOf("DONE"))
            $summaryPart | Should Match "Carpeta Resumen"
            $summaryPart | Should Match "Personalizado"
            $summaryPart | Should Match "\.git"
            $summaryPart | Should Match "\.zip"
            $summaryPart | Should Match "resumen-install"
            $summaryPart | Should Match "No, solo cuando lo abras"
            $summaryPart | Should Not Match "Documentos"
            $summaryPart | Should Not Match "Equilibrado"
            $donePart | Should Match "Carpeta Resumen"
            $donePart | Should Match "Personalizado"
            $donePart | Should Match "Inicio manual"
        } finally { Remove-Sandbox $sandbox }
    }

    It "termina el arbol con taskkill y sanea -SourceDir y logs de etapa" {
        $text = Read-TextUtf8 (Join-Path $script:ScriptsDir "installer-wizard.ps1")
        $text.Contains("taskkill.exe") | Should Be $true
        ($text -match '/PID .* /T /F') | Should Be $true
        $text.Contains("TrimEnd([char]92") | Should Be $true
        $text.Contains("TempStageLog") | Should Be $true
        $text.Contains("-StageLogPath") | Should Be $true
        $text.Contains("Render-Summary") | Should Be $true
        $text.Contains("Render-Done") | Should Be $true
    }

    It "arranca y renderiza en modo -SmokeTest con exit 0" {
        $wizard = Join-Path $script:ScriptsDir "installer-wizard.ps1"
        $args = "-NoProfile -ExecutionPolicy Bypass -STA -File " + (ConvertTo-ArgQuoted $wizard) + " -SmokeTest"
        $r = Invoke-ProcessFile -FilePath $script:PsExe -Arguments $args -WorkingDirectory $script:RepoRoot
        $r.Code | Should Be 0
    }
}

Describe "Instalar Spotlite.cmd" {
    It "sin argumentos avisa si falta installer-wizard.ps1 junto al wrapper" {
        $sandbox = New-Sandbox
        try {
            $cmd = Join-Path $sandbox "Instalar Spotlite.cmd"
            Copy-Item -LiteralPath (Join-Path $script:ScriptsDir "Instalar Spotlite.cmd") -Destination $cmd
            $r = Invoke-WrapperCmd -CmdPath $cmd -WorkingDirectory $sandbox -Environment @{ NOPAUSE = "1" }
            $r.Code | Should Not Be 0
            $r.Output | Should Match "No se encontr.*installer-wizard[.]ps1"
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

Describe "VS23 activos, lanzador y desinstalador gráfico" {
    It "assets/spotlite.ico y los PNG son válidos e íntegros" {
        $assets = Join-Path $script:RepoRoot "assets"
        $ico = Join-Path $assets "spotlite.ico"
        (Test-Path -LiteralPath $ico -PathType Leaf) | Should Be $true
        $bytes = [IO.File]::ReadAllBytes($ico)
        ($bytes.Length -gt 10000) | Should Be $true
        ($bytes[0] -eq 0 -and $bytes[1] -eq 0 -and $bytes[2] -eq 1 -and $bytes[3] -eq 0) | Should Be $true
        $count = [int]$bytes[4] + ([int]$bytes[5] -shl 8)
        $count | Should Be 7
        $sizes = @()
        for ($i = 0; $i -lt $count; $i++) {
            $w = [int]$bytes[6 + ($i * 16)]
            if ($w -eq 0) { $w = 256 }
            $sizes += $w
        }
        foreach ($expected in @(16, 32, 48, 256)) { ($sizes -contains $expected) | Should Be $true }
        Add-Type -AssemblyName System.Drawing -ErrorAction SilentlyContinue
        foreach ($spec in @(@("spotlite.png", 256), @("spotlite-64.png", 64), @("spotlite-32.png", 32))) {
            $path = Join-Path $assets $spec[0]
            (Test-Path -LiteralPath $path -PathType Leaf) | Should Be $true
            $bmp = New-Object System.Drawing.Bitmap($path)
            try {
                $bmp.Width | Should Be $spec[1]
                $bmp.Height | Should Be $spec[1]
                if ($spec[0] -eq "spotlite-32.png") {
                    $bmp.GetPixel(0, 0).A | Should Be 0
                    ($bmp.GetPixel(16, 16).A -gt 0) | Should Be $true
                }
            } finally { $bmp.Dispose() }
        }
    }

    It "SpotliteSetup.exe --uninstall funciona sin spotlite.exe ni spotlite-cli.exe junto al exe" {
        $sandbox = New-Sandbox
        try {
            $appDir = Join-Path $sandbox "app"
            [void][IO.Directory]::CreateDirectory($appDir)
            $tempDir = Join-Path $sandbox "temp"
            [void][IO.Directory]::CreateDirectory($tempDir)
            $setup = Build-SetupExeForTest -Directory $sandbox
            $exe = Join-Path $appDir "SpotliteSetup.exe"
            Copy-Item -LiteralPath $setup -Destination $exe
            $probe = Join-Path $sandbox "uninstall-probe.txt"
            $args = "--uninstall -SmokeSummaryProbe " + (ConvertTo-ArgQuoted $probe)
            $r = Invoke-ProcessFile -FilePath $exe -Arguments $args -WorkingDirectory $appDir -Environment @{ SPOTLITE_SETUP_QUIET = "1"; TEMP = $tempDir; TMP = $tempDir }
            $r.Code | Should Be 0
            $text = Read-TextUtf8 $probe
            $text | Should Match "PURGE_DEFAULT=False"
            $text | Should Match "LOGO=.*spotlite\.png"
            $text | Should Match "Desinstalación completada\.=100"
            (Read-TextUtf8 (Join-Path $tempDir "SpotliteSetup.log")) | Should Match "Modo desinstalación detectado"
        } finally { Remove-Sandbox $sandbox }
    }

    It "uninstaller-wizard.ps1 tiene XAML válido con los controles esperados" {
        $text = Read-TextUtf8 (Join-Path $script:ScriptsDir "uninstaller-wizard.ps1")
        $start = $text.IndexOf("`$xaml = @'")
        ($start -ge 0) | Should Be $true
        $from = $start + "`$xaml = @'".Length
        $end = $text.IndexOf("`n'@", $from)
        ($end -gt $from) | Should Be $true
        $xaml = $text.Substring($from, $end - $from)
        [xml]$doc = $xaml
        $doc.DocumentElement.LocalName | Should Be "Window"
        foreach ($name in @("PanelConfirm", "PanelProgress", "PanelDone", "RemoveDataCheck", "ProcessWarning", "ProgressStage", "ProgressDetail", "ProgressTrack", "ProgressFill", "TaskList", "RetryBtn", "Close2Btn", "CancelBtn", "UninstallBtn")) {
            ($xaml -match ('x:Name="' + [regex]::Escape($name) + '"')) | Should Be $true
        }
        $xaml | Should Match 'IsChecked="False"'
        foreach ($token in @("-InstallDir", "-TaskName", "-SkipTask", "-Version", "-LogoPath", "-SmokeSummaryProbe", "-SelfCleanup", "taskkill.exe", "/T /F")) {
            $text.Contains($token) | Should Be $true
        }
    }

    It "uninstaller-wizard.ps1 detecta DataDir con BOM, logo, tarea y mapeo de etapas" {
        $sandbox = New-Sandbox
        try {
            $local = Join-Path $sandbox "local"
            $default = Join-Path $local "spotlite"
            $custom = Join-Path $sandbox "datosPersonalizados"
            $bin = Join-Path $sandbox "bin"
            [void][IO.Directory]::CreateDirectory($default)
            [void][IO.Directory]::CreateDirectory($custom)
            [void][IO.Directory]::CreateDirectory($bin)
            $bom = New-Object System.Text.UTF8Encoding($true)
            [IO.File]::WriteAllText((Join-Path $default "data-dir.txt"), [IO.Path]::GetFullPath($custom), $bom)
            $probe = Join-Path $sandbox "probe.txt"
            $logo = Join-Path $script:RepoRoot "assets\spotlite.png"
            $args = "-InstallDir " + (ConvertTo-ArgQuoted $bin) + " -SkipTask -TaskName DemoTask -LogoPath " + (ConvertTo-ArgQuoted $logo) + " -SmokeSummaryProbe " + (ConvertTo-ArgQuoted $probe)
            $r = Invoke-ProcessFile -FilePath $script:PsExe -Arguments ("-NoProfile -ExecutionPolicy Bypass -STA -File " + (ConvertTo-ArgQuoted (Join-Path $script:ScriptsDir "uninstaller-wizard.ps1")) + " " + $args) -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Be 0
            $text = Read-TextUtf8 $probe
            $text | Should Match ("DATADIR=" + [regex]::Escape([IO.Path]::GetFullPath($custom)))
            $text | Should Match ("INSTALLDIR=" + [regex]::Escape([IO.Path]::GetFullPath($bin)))
            $text | Should Match "SKIPTASK=True"
            $text | Should Match "PURGE_DEFAULT=False"
            $text | Should Match "STAGE:Quitando tarea programada 'Spotlite'\.\.\.=10"
            $text | Should Match "STAGE:Cerrando procesos activos de Spotlite\.\.\.=22"
            $text | Should Match "STAGE:Borrando datos de usuario, índice y preferencias\.\.\.=78"
            $text | Should Match "STAGE:Desinstalación completada\.=100"
        } finally { Remove-Sandbox $sandbox }
    }
}

Describe "VS23 uninstall.ps1 y cierre de procesos" {
    It "emite StageLogPath UTF-8 sin BOM y elimina uninstaller-wizard.ps1 y spotlite.png" {
        $sandbox = New-Sandbox
        try {
            $local = Join-Path $sandbox "local"
            $install = Join-Path $sandbox "bin"
            [void][IO.Directory]::CreateDirectory($install)
            Write-TextFile (Join-Path $install "spotlite.exe") "x"
            Write-TextFile (Join-Path $install "uninstaller-wizard.ps1") "x"
            Write-TextFile (Join-Path $install "spotlite.png") "x"
            Write-TextFile (Join-Path $install "uninstall.ps1") "x"
            $stageLog = Join-Path $sandbox "uninstall-stage.log"
            $r = Invoke-ScriptFile $script:Uninstall @("-InstallDir", $install, "-SkipTask", "-StageLogPath", $stageLog) -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Be 0
            (Test-Path -LiteralPath (Join-Path $install "uninstaller-wizard.ps1")) | Should Be $false
            (Test-Path -LiteralPath (Join-Path $install "spotlite.png")) | Should Be $false
            $bytes = [IO.File]::ReadAllBytes($stageLog)
            ($bytes.Length -gt 0) | Should Be $true
            ($bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF) | Should Be $false
            $text = (New-Object System.Text.UTF8Encoding($false, $true)).GetString($bytes)
            $text | Should Match "\[STAGE\] Tarea programada omitida \(-SkipTask\)\."
            $text | Should Match "Cerrando procesos activos"
            $text | Should Match "Eliminando accesos directos"
            $text | Should Match "Borrando binarios"
            $text | Should Match "Desinstalación completada\."
        } finally { Remove-Sandbox $sandbox }
    }

    It "install-release.ps1 y uninstall.ps1 usan taskkill /T /F y mensaje accionable" {
        foreach ($path in @($script:InstallRelease, $script:Uninstall)) {
            $text = Read-TextUtf8 $path
            $text.Contains("taskkill.exe") | Should Be $true
            $text.Contains("/T /F") | Should Be $true
            $text.Contains("Si Spotlite se inició como administrador, ciérralo manualmente o ejecuta este asistente como administrador.") | Should Be $true
        }
    }
}

Describe "VS23 Desinstalar Spotlite.cmd" {
    It "con SPOTLITE_UNINSTALL_NO_GUI=1 usa el flujo CLI aunque exista uninstaller-wizard.ps1" {
        $sandbox = New-Sandbox
        try {
            $pkg = Join-Path $sandbox "pkg"
            [void][IO.Directory]::CreateDirectory($pkg)
            $cmd = Join-Path $pkg "Desinstalar Spotlite.cmd"
            Copy-Item -LiteralPath $script:UninstallCmd -Destination $cmd
            Write-TextFile (Join-Path $pkg "uninstaller-wizard.ps1") "GUI-STUB"
            $marker = Join-Path $sandbox "cli-called.txt"
            $stub = @"
param([Parameter(ValueFromRemainingArguments=`$true)][string[]]`$Rest)
Set-Content -LiteralPath '$marker' -Value (`$Rest -join ' ') -Encoding UTF8
exit 0
"@
            Write-TextFile (Join-Path $pkg "uninstall.ps1") $stub
            $r = Invoke-WrapperCmd -CmdPath $cmd -Arguments @() -WorkingDirectory $pkg -Environment @{ NOPAUSE = "1"; SPOTLITE_UNINSTALL_NO_GUI = "1" }
            $r.Code | Should Be 0
            (Test-Path -LiteralPath $marker -PathType Leaf) | Should Be $true
            (Read-TextUtf8 $marker) | Should Match "-KeepSelfCmd"
            $srcText = Read-TextUtf8 $script:UninstallCmd
            $srcText | Should Match "uninstaller-wizard\.ps1"
            $srcText | Should Match "-SelfCleanup"
            $srcText | Should Match "SPOTLITE_UNINSTALL_NO_GUI"
        } finally { Remove-Sandbox $sandbox }
    }
}

Describe "VS23 install-release.ps1 copias y progreso de indexado" {
    It "copia uninstaller-wizard.ps1 y spotlite.png y traduce [PROGRESS] a [STAGE]" {
        $sandbox = New-Sandbox
        try {
            $src = Join-Path $sandbox "src"
            New-FakeInstallSource -Path $src
            New-CliProgressStub -ExePath (Join-Path $src "spotlite-cli.exe")
            Copy-Item -LiteralPath (Join-Path $script:ScriptsDir "uninstaller-wizard.ps1") -Destination (Join-Path $src "uninstaller-wizard.ps1")
            Copy-Item -LiteralPath (Join-Path $script:RepoRoot "assets\spotlite.png") -Destination (Join-Path $src "spotlite.png")
            $root = Join-Path $sandbox "root"
            [void][IO.Directory]::CreateDirectory($root)
            $local = Join-Path $sandbox "local"
            $dest = Join-Path $sandbox "bin"
            $data = Join-Path $sandbox "data"
            $stageLog = Join-Path $sandbox "install-stage.log"
            $r = Invoke-ScriptFile $script:InstallRelease @("-SourceDir", $src, "-InstallDir", $dest, "-DataDir", $data, "-Roots", $root, "-StageLogPath", $stageLog, "-NoAutostart", "-NoLaunch") -Environment @{ LOCALAPPDATA = $local }
            $r.Code | Should Be 0
            (Test-Path -LiteralPath (Join-Path $dest "uninstaller-wizard.ps1") -PathType Leaf) | Should Be $true
            (Test-Path -LiteralPath (Join-Path $dest "spotlite.png") -PathType Leaf) | Should Be $true
            $bytes = [IO.File]::ReadAllBytes($stageLog)
            ($bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF) | Should Be $false
            $text = (New-Object System.Text.UTF8Encoding($false, $true)).GetString($bytes)
            $text.Contains("[STAGE] Indexando C:\docs\sub… (2 carpetas · 3 archivos)") | Should Be $true
            $text.Contains("[STAGE] Indexando apps de Windows…") | Should Be $true
            $text.Contains("[STAGE] Guardando índice en disco…") | Should Be $true
            $text.Contains("[STAGE] Índice listo: 3 entradas en 1.2 s.") | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }
}

Describe "VS23 installer-wizard.ps1 progreso y logo" {
    It "el progreso de indexado es fluido, con detalle y sin retroceder" {
        $sandbox = New-Sandbox
        try {
            $probe = Join-Path $sandbox "progress-probe.txt"
            $wizard = Join-Path $script:ScriptsDir "installer-wizard.ps1"
            $r = Invoke-ProcessFile -FilePath $script:PsExe -Arguments ("-NoProfile -ExecutionPolicy Bypass -STA -File " + (ConvertTo-ArgQuoted $wizard) + " -SmokeProgressProbe " + (ConvertTo-ArgQuoted $probe)) -WorkingDirectory $script:RepoRoot
            $r.Code | Should Be 0
            $lines = @((Read-TextUtf8 $probe) -split "`r?`n" | Where-Object { $_ })
            ($lines.Count -ge 10) | Should Be $true
            $scan1 = ($lines | Where-Object { $_ -match '^Indexando C:\\tmp\\docs…' }) | Select-Object -First 1
            $scan2 = ($lines | Where-Object { $_ -match '^Indexando C:\\tmp\\docs\\proyectos…' }) | Select-Object -First 1
            ($null -ne $scan1) | Should Be $true
            ($null -ne $scan2) | Should Be $true
            $p1 = [int]($scan1.Split("|")[2].TrimEnd("%"))
            $p2 = [int]($scan2.Split("|")[2].TrimEnd("%"))
            ($p1 -ge 35 -and $p1 -le 76) | Should Be $true
            ($p2 -gt $p1 -and $p2 -le 76) | Should Be $true
            $scan1.Split("|")[1] | Should Be "10 carpetas · 120 archivos"
            $scan2.Split("|")[1] | Should Be "45 carpetas · 480 archivos"
            (@($lines | Where-Object { $_ -like "Indexando apps de Windows…*|78%" }).Count) | Should Be 1
            (@($lines | Where-Object { $_ -like "Guardando índice en disco…*|84%" }).Count) | Should Be 1
            (@($lines | Where-Object { $_ -like "Índice listo: 480 entradas en 1.2 s.*|86%" }).Count) | Should Be 1
            ($lines[-1] -like "*|100%") | Should Be $true
            $text = Read-TextUtf8 $wizard
            $text.Contains("-LogoPath") | Should Be $true
            $text.Contains("spotlite.png") | Should Be $true
            $text.Contains("WelcomeLogo") | Should Be $true
            $text.Contains("DoneLogo") | Should Be $true
            $text.Contains("ProgressDetail") | Should Be $true
        } finally { Remove-Sandbox $sandbox }
    }
}

Describe "VS23 release.yml" {
    It "declara 14 archivos coherentes e incluye assets y wizard de desinstalación" {
        $release = Read-TextUtf8 $script:ReleaseYml
        $release.Contains('"uninstaller-wizard.ps1"') | Should Be $true
        $release.Contains('"spotlite.png"') | Should Be $true
        $release.Contains('assets\spotlite.ico') | Should Be $true
        $release.Contains('assets\spotlite.png') | Should Be $true
        $release.Contains('scripts\uninstaller-wizard.ps1') | Should Be $true
        ([regex]::Matches($release, 'Count -ne 14')).Count | Should Be 2
        $release.Contains('ExtractAssociatedIcon') | Should Be $true
    }
}
