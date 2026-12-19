#Requires -Version 5.1
<#
.SYNOPSIS
    Corre los tests `#[ignore = "requiere administrador"]` de spotlite-usn pidiendo UAC.
.DESCRIPTION
    Lanza una ventana de PowerShell elevada (Start-Process -Verb RunAs) en la raíz
    del workspace y ejecuta: cargo test -p spotlite-usn -- --ignored --nocapture
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$workspace = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
$escaped = $workspace.Replace("'", "''")
$command = @"
Set-Location -LiteralPath '$escaped'
cargo test -p spotlite-usn -- --ignored --nocapture
`$code = `$LASTEXITCODE
Write-Host ''
if (`$code -eq 0) { Write-Host 'Tests elevados de spotlite-usn: OK' -ForegroundColor Green }
else { Write-Host "Tests elevados de spotlite-usn: FALLARON (exit `$code)" -ForegroundColor Red }
Read-Host 'Presiona Enter para cerrar'
exit `$code
"@

Write-Host "Solicitando elevación (UAC) para correr los tests ignorados de spotlite-usn en:"
Write-Host "  $workspace"
$proc = Start-Process -FilePath 'powershell.exe' `
    -Verb RunAs `
    -Wait `
    -PassThru `
    -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-Command', $command)

if ($null -eq $proc) {
    Write-Error 'No se pudo lanzar el proceso elevado (¿se rechazó el UAC?).'
    exit 1
}
if ($proc.ExitCode -ne 0) {
    Write-Warning "La ventana elevada terminó con código $($proc.ExitCode)."
    exit $proc.ExitCode
}
Write-Host 'Tests elevados finalizados correctamente.' -ForegroundColor Green
