#Requires -Version 5.1
# Uso: uninstaller-wizard.ps1 -LogoPath <spotlite.png> -SmokeSummaryProbe <archivo>
<#
.SYNOPSIS
  Asistente gráfico de desinstalación de Spotlite (WPF, sin dependencias externas).

.DESCRIPTION
  Detecta la carpeta de instalación, la carpeta de datos (data-dir.txt con BOM tolerado)
  y los procesos activos de Spotlite/spotlite-cli. Permite desinstalar conservando los
  datos del usuario por defecto, o borrarlos marcando la casilla correspondiente.

  Ejecuta uninstall.ps1 en un proceso hijo oculto con -StageLogPath UTF-8 sin BOM y
  muestra progreso real por etapas. Si se cierra durante la desinstalación pide
  confirmación y termina el árbol de procesos con taskkill /T /F.

.PARAMETER InstallDir
  Carpeta de instalación. Default: %LOCALAPPDATA%\spotlite\bin

.PARAMETER TaskName
  Nombre de la tarea programada. Default: Spotlite

.PARAMETER SkipTask
  Omite la tarea programada (pruebas/entornos sin permisos).

.PARAMETER Version
  Versión a mostrar en la cabecera.

.PARAMETER LogoPath
  Ruta opcional a spotlite.png; si falta se busca junto al script y si no hay, se usa
  un fallback geométrico limpio.

.PARAMETER SmokeSummaryProbe
  Modo de prueba determinista: escribe en la ruta indicada el resumen detectado y el
  mapeo de etapas, y sale sin mostrar la ventana ni ejecutar la desinstalación.

.PARAMETER SelfCleanup
  Programa la limpieza diferida de los archivos propios del desinstalador cuando el
  asistente se ejecutó desde la carpeta de instalación.
#>
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "spotlite\bin"),
    [string]$TaskName = "Spotlite",
    [switch]$SkipTask,
    [string]$Version = "",
    [string]$LogoPath = "",
    [string]$SmokeSummaryProbe = "",
    [switch]$SelfCleanup
)

$ErrorActionPreference = "Stop"
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:ScriptDir = $PSScriptRoot
$script:TempFiles = New-Object System.Collections.Generic.List[string]
$script:InstallProc = $null
$script:InstallTimer = $null
$script:TempStageLog = ""
$script:TempOutLog = ""
$script:TempErrLog = ""
$script:Step = 0
$script:InstallFailed = $false
$script:LastStage = ""
$script:CurrentPct = 0
$script:Window = $null
$script:InstallSuccess = $false
$script:InstallOutput = ""
$script:InstallWarnings = @()

function Test-IsAbsoluteWindowsPath {
    param([string]$Path)
    if ([string]::IsNullOrWhiteSpace($Path)) { return $false }
    $p = $Path.Trim()
    if ($p.Length -ge 3 -and $p[0] -match '^[A-Za-z]$' -and $p[1] -eq ':' -and ($p[2] -eq [char]92 -or $p[2] -eq '/')) { return $true }
    if ($p.Length -ge 5 -and $p[0] -eq [char]92 -and $p[1] -eq [char]92) {
        $parts = $p.Substring(2).Split([char[]]@([char]92, [char]'/'), 3)
        return ($parts.Length -ge 2 -and $parts[0].Length -gt 0 -and $parts[1].Length -gt 0)
    }
    return $false
}

function Read-SharedBytes {
    param([string]$Path)
    if ([string]::IsNullOrWhiteSpace($Path) -or -not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $null }
    try {
        $fs = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
        try {
            $ms = New-Object IO.MemoryStream
            try { $fs.CopyTo($ms); return $ms.ToArray() } finally { $ms.Dispose() }
        } finally { $fs.Dispose() }
    } catch { return $null }
}

function Decode-StageBytes {
    param([byte[]]$Bytes)
    if ($null -eq $Bytes -or $Bytes.Length -eq 0) { return "" }
    $strict = New-Object System.Text.UTF8Encoding($false, $true)
    try { return ($strict.GetString($Bytes)).TrimStart([char]0xFEFF) } catch { }
    for ($trim = 1; $trim -le 3; $trim++) {
        if ($Bytes.Length -gt $trim) {
            try { return ($strict.GetString($Bytes, 0, $Bytes.Length - $trim)).TrimStart([char]0xFEFF) } catch { }
        }
    }
    return ""
}

function Read-StageText {
    param([string]$Path)
    $bytes = Read-SharedBytes -Path $Path
    if ($null -eq $bytes) { return @() }
    $text = Decode-StageBytes -Bytes $bytes
    if ([string]::IsNullOrEmpty($text)) { return @() }
    return @($text -split "`r?`n")
}

function Read-TextGroup {
    param([string]$Path)
    $bytes = Read-SharedBytes -Path $Path
    if ($null -eq $bytes -or $bytes.Length -eq 0) { return "" }
    $strict = New-Object System.Text.UTF8Encoding($false, $true)
    try { return $strict.GetString($bytes) } catch { }
    try {
        $oem = [System.Text.Encoding]::GetEncoding([System.Globalization.CultureInfo]::CurrentCulture.TextInfo.OEMCodePage)
        return $oem.GetString($bytes)
    } catch { return "" }
}

function Resolve-WizardVersion {
    param([string]$Requested)
    if (-not [string]::IsNullOrWhiteSpace($Requested)) { return $Requested.Trim() }
    $setupExe = Join-Path $script:ScriptDir "SpotliteSetup.exe"
    if (Test-Path -LiteralPath $setupExe -PathType Leaf) {
        try {
            $info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($setupExe)
            if (-not [string]::IsNullOrWhiteSpace($info.ProductVersion)) { return $info.ProductVersion.Trim() }
        } catch { }
    }
    $cargoToml = Join-Path (Split-Path -Parent $script:ScriptDir) "Cargo.toml"
    if (Test-Path -LiteralPath $cargoToml -PathType Leaf) {
        $inWorkspace = $false
        foreach ($line in [IO.File]::ReadAllLines($cargoToml)) {
            $trim = $line.Trim()
            if ($trim -eq "[workspace.package]") { $inWorkspace = $true; continue }
            if ($inWorkspace -and $trim -match '^\[.+\]$') { $inWorkspace = $false }
            if ($inWorkspace -and $trim -match '^version\s*=\s*"([^"]+)"') { return $Matches[1] }
        }
    }
    return "0.1.0"
}

function Resolve-DataDir {
    param([string]$LocalAppData)
    $defaultData = Join-Path $LocalAppData "spotlite"
    $pointer = Join-Path $defaultData "data-dir.txt"
    if (Test-Path -LiteralPath $pointer -PathType Leaf) {
        try {
            $raw = [IO.File]::ReadAllText($pointer, [Text.Encoding]::UTF8).TrimStart([char]0xFEFF).Trim()
            if (Test-IsAbsoluteWindowsPath -Path $raw) {
                try { return ([IO.Path]::GetFullPath($raw)).TrimEnd([char]92, [char]'/') } catch { }
            }
        } catch { }
    }
    return ([IO.Path]::GetFullPath($defaultData)).TrimEnd([char]92, [char]'/')
}

function Get-SpotliteProcessIds {
    $ids = New-Object System.Collections.Generic.List[int]
    foreach ($name in @("spotlite", "spotlite-cli")) {
        foreach ($p in @(Get-Process -Name $name -ErrorAction SilentlyContinue)) {
            if ($null -ne $p) { [void]$ids.Add([int]$p.Id) }
        }
    }
    return @($ids | Sort-Object -Unique)
}

function Get-RegisteredShortcuts {
    param([string]$Directory)
    $listPath = Join-Path $Directory "shortcuts.txt"
    if (-not (Test-Path -LiteralPath $listPath -PathType Leaf)) { return @() }
    try {
        return @([IO.File]::ReadAllLines($listPath) | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    } catch { return @() }
}

function Get-UninstallerStageProgress {
    param([string]$StageText)
    $s = ([string]$StageText).ToLowerInvariant()
    if ($s -match 'quitando tarea|tarea programada omitida|eliminando tarea') { return 10 }
    if ($s -match 'cerrando') { return 22 }
    if ($s -match 'eliminando accesos|accesos directos') { return 35 }
    if ($s -match 'borrando binarios|borrando archivos') { return 52 }
    if ($s -match 'borrando datos') { return 78 }
    if ($s -match 'desinstalación completada|desinstalacion completada') { return 100 }
    return $null
}

function Uninstaller-StageDetail {
    param([string]$StageText)
    $s = [string]$StageText
    if ($s -match '^Cerrando instancia activa de Spotlite \((PID: [^)]+)\)') { return "Procesos: $($Matches[1])" }
    if ($s -match '^Borrando datos') { return "Borrando índice, preferencias e historial" }
    if ($s -match '^Tarea programada omitida') { return "Se conserva la tarea $TaskName" }
    return ""
}

function Get-ShortcutLabel {
    param([int]$Count)
    if ($Count -le 0) { return "Ninguno registrado" }
    if ($Count -eq 1) { return "1 acceso directo registrado" }
    return "$Count accesos directos registrados"
}

$script:Version = Resolve-WizardVersion -Requested $Version
$script:InstallDirFull = ([IO.Path]::GetFullPath($InstallDir)).TrimEnd([char]92, [char]'/')
$script:DataDirFull = Resolve-DataDir -LocalAppData $env:LOCALAPPDATA
$script:ShortcutPaths = @(Get-RegisteredShortcuts -Directory $script:InstallDirFull)
$script:ProcessIds = @(Get-SpotliteProcessIds)
$script:LogoFile = ""
if (-not [string]::IsNullOrWhiteSpace($LogoPath) -and (Test-Path -LiteralPath $LogoPath -PathType Leaf)) {
    $script:LogoFile = [IO.Path]::GetFullPath($LogoPath)
} else {
    $candidate = Join-Path $script:ScriptDir "spotlite.png"
    if (Test-Path -LiteralPath $candidate -PathType Leaf) { $script:LogoFile = [IO.Path]::GetFullPath($candidate) }
}

if (-not [string]::IsNullOrWhiteSpace($SmokeSummaryProbe)) {
    $lines = New-Object System.Collections.Generic.List[string]
    [void]$lines.Add("VERSION=$($script:Version)")
    [void]$lines.Add("INSTALLDIR=$($script:InstallDirFull)")
    [void]$lines.Add("DATADIR=$($script:DataDirFull)")
    [void]$lines.Add("TASKNAME=$TaskName")
    [void]$lines.Add("SKIPTASK=$([bool]$SkipTask)")
    [void]$lines.Add("SHORTCUTS=$($script:ShortcutPaths.Count)")
    [void]$lines.Add("PIDS=$((@($script:ProcessIds) -join ','))")
    [void]$lines.Add("LOGO=$($script:LogoFile)")
    [void]$lines.Add("PURGE_DEFAULT=False")
    foreach ($stage in @("Quitando tarea programada 'Spotlite'...", "Cerrando procesos activos de Spotlite...", "Eliminando accesos directos registrados...", "Borrando binarios y archivos propios...", "Borrando datos de usuario, índice y preferencias...", "Desinstalación completada.")) {
        $pct = Get-UninstallerStageProgress -StageText $stage
        [void]$lines.Add("STAGE:$stage=$pct")
    }
    $probeDir = Split-Path -Parent $SmokeSummaryProbe
    if ($probeDir -and -not (Test-Path -LiteralPath $probeDir)) { [void][IO.Directory]::CreateDirectory($probeDir) }
    [IO.File]::WriteAllText($SmokeSummaryProbe, (($lines -join "`n") + "`n"), $utf8NoBom)
    return
}

Add-Type -AssemblyName PresentationFramework
Add-Type -AssemblyName PresentationCore
Add-Type -AssemblyName WindowsBase
Add-Type -AssemblyName System.Drawing

$logoUri = ""
if (-not [string]::IsNullOrWhiteSpace($script:LogoFile)) {
    $logoUri = ([Uri]$script:LogoFile).AbsoluteUri
}
$xaml = @'
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
        xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
        Title="Desinstalar Spotlite" Width="840" Height="580"
        WindowStartupLocation="CenterScreen" ResizeMode="NoResize"
        WindowStyle="None" AllowsTransparency="True" Background="Transparent"
        FontFamily="Segoe UI Variable Display, Segoe UI" UseLayoutRounding="True" SnapsToDevicePixels="True">
  <Window.Resources>
    <SolidColorBrush x:Key="Bg" Color="#0F1115"/>
    <SolidColorBrush x:Key="Card" Color="#09FFFFFF"/>
    <Style x:Key="PrimaryBtn" TargetType="Button">
      <Setter Property="Background" Value="#6EA8FE"/>
      <Setter Property="Foreground" Value="#081120"/>
      <Setter Property="FontSize" Value="12"/>
      <Setter Property="FontWeight" Value="SemiBold"/>
      <Setter Property="Padding" Value="16,9"/>
      <Setter Property="Cursor" Value="Hand"/>
      <Setter Property="BorderThickness" Value="0"/>
      <Setter Property="Template">
        <Setter.Value>
          <ControlTemplate TargetType="Button">
            <Border x:Name="b" Background="{TemplateBinding Background}" CornerRadius="9" Padding="{TemplateBinding Padding}">
              <ContentPresenter HorizontalAlignment="Center" VerticalAlignment="Center"/>
            </Border>
            <ControlTemplate.Triggers>
              <Trigger Property="IsMouseOver" Value="True"><Setter TargetName="b" Property="Opacity" Value="0.9"/></Trigger>
              <Trigger Property="IsEnabled" Value="False"><Setter TargetName="b" Property="Opacity" Value="0.45"/></Trigger>
            </ControlTemplate.Triggers>
          </ControlTemplate>
        </Setter.Value>
      </Setter>
    </Style>
    <Style x:Key="SecondaryBtn" TargetType="Button">
      <Setter Property="Background" Value="#12FFFFFF"/>
      <Setter Property="Foreground" Value="#E7ECF5"/>
      <Setter Property="BorderBrush" Value="#26FFFFFF"/>
      <Setter Property="BorderThickness" Value="1"/>
      <Setter Property="FontSize" Value="12"/>
      <Setter Property="Padding" Value="14,9"/>
      <Setter Property="Cursor" Value="Hand"/>
      <Setter Property="Template">
        <Setter.Value>
          <ControlTemplate TargetType="Button">
            <Border x:Name="b" Background="{TemplateBinding Background}" BorderBrush="{TemplateBinding BorderBrush}" BorderThickness="{TemplateBinding BorderThickness}" CornerRadius="9" Padding="{TemplateBinding Padding}">
              <ContentPresenter HorizontalAlignment="Center" VerticalAlignment="Center"/>
            </Border>
            <ControlTemplate.Triggers>
              <Trigger Property="IsMouseOver" Value="True"><Setter TargetName="b" Property="Background" Value="#1FFFFFFF"/></Trigger>
              <Trigger Property="IsEnabled" Value="False"><Setter TargetName="b" Property="Opacity" Value="0.45"/></Trigger>
            </ControlTemplate.Triggers>
          </ControlTemplate>
        </Setter.Value>
      </Setter>
    </Style>
    <Style x:Key="GhostBtn" TargetType="Button">
      <Setter Property="Background" Value="Transparent"/>
      <Setter Property="Foreground" Value="#B9C6DA"/>
      <Setter Property="BorderThickness" Value="0"/>
      <Setter Property="FontSize" Value="12"/>
      <Setter Property="Padding" Value="10,7"/>
      <Setter Property="Cursor" Value="Hand"/>
    </Style>
    <Style x:Key="DarkCheck" TargetType="CheckBox">
      <Setter Property="Foreground" Value="#EEF3FB"/>
      <Setter Property="FontSize" Value="12"/>
      <Setter Property="Margin" Value="0,4"/>
    </Style>
  </Window.Resources>
  <Border Background="#0F1115" BorderBrush="#22FFFFFF" BorderThickness="1" CornerRadius="16">
    <Grid>
      <Grid.RowDefinitions>
        <RowDefinition Height="48"/>
        <RowDefinition Height="*"/>
        <RowDefinition Height="64"/>
      </Grid.RowDefinitions>
      <Border x:Name="TitleBar" Grid.Row="0" Background="#101217" BorderBrush="#12FFFFFF" BorderThickness="0,0,0,1" CornerRadius="16,16,0,0">
        <Grid>
          <StackPanel Orientation="Horizontal" Margin="18,0,0,0" VerticalAlignment="Center">
            <Image x:Name="HeaderLogo" Width="22" Height="22" Visibility="Collapsed" Stretch="Uniform"/>
            <Border x:Name="HeaderLogoFallback" Width="24" Height="24" CornerRadius="7" Background="#6EA8FE">
              <TextBlock Text="&#xE74D;" FontFamily="Segoe MDL2 Assets" FontSize="12" Foreground="#0B1220" HorizontalAlignment="Center" VerticalAlignment="Center"/>
            </Border>
            <TextBlock Text="Desinstalar Spotlite" Foreground="#D5DCE8" FontSize="12" Margin="9,0,0,0" VerticalAlignment="Center"/>
            <Border Background="#0DFFFFFF" BorderBrush="#12FFFFFF" BorderThickness="1" CornerRadius="9" Margin="9,0,0,0" Padding="7,2">
              <TextBlock x:Name="VersionBadge" Text="v0.1.0" Foreground="#7B879B" FontSize="9.5"/>
            </Border>
          </StackPanel>
          <Button x:Name="CloseBtn" Content="&#xE8BB;" FontFamily="Segoe MDL2 Assets" Style="{StaticResource GhostBtn}" Width="30" Height="26" HorizontalAlignment="Right" Margin="0,0,10,0" VerticalAlignment="Center"/>
        </Grid>
      </Border>
      <Grid Grid.Row="1" Margin="30,22,30,10">
        <StackPanel x:Name="PanelConfirm">
          <StackPanel Orientation="Horizontal">
            <Image x:Name="ConfirmLogo" Width="48" Height="48" Stretch="Uniform"/>
            <Border x:Name="ConfirmLogoFallback" Width="48" Height="48" CornerRadius="14" Background="#6EA8FE" Visibility="Collapsed">
              <TextBlock Text="&#xE74D;" FontFamily="Segoe MDL2 Assets" FontSize="22" Foreground="#0B1220" HorizontalAlignment="Center" VerticalAlignment="Center"/>
            </Border>
            <StackPanel Margin="14,2,0,0">
              <TextBlock Text="¿Desinstalar Spotlite?" Foreground="#F4F6FA" FontSize="24" FontWeight="SemiBold"/>
              <TextBlock Text="Revisa qué se eliminará. Tus archivos personales nunca se tocan." Foreground="#B0BBCD" FontSize="12.5" Margin="0,5,0,0"/>
            </StackPanel>
          </StackPanel>
          <Border Background="#09FFFFFF" BorderBrush="#14FFFFFF" BorderThickness="1" CornerRadius="12" Padding="14,8" Margin="0,16,0,0">
            <StackPanel>
              <StackPanel Margin="0,4">
                <TextBlock Text="CARPETA DE INSTALACIÓN" Foreground="#7B879B" FontSize="9.5"/>
                <TextBlock x:Name="InstallDirText" Foreground="#EAF0F9" FontSize="12" TextWrapping="Wrap" Margin="0,2,0,0"/>
              </StackPanel>
              <StackPanel Margin="0,7,0,4">
                <TextBlock Text="DATOS Y PREFERENCIAS" Foreground="#7B879B" FontSize="9.5"/>
                <TextBlock x:Name="DataDirText" Foreground="#EAF0F9" FontSize="12" TextWrapping="Wrap" Margin="0,2,0,0"/>
              </StackPanel>
              <StackPanel Margin="0,7,0,4">
                <TextBlock Text="SE ELIMINARÁ" Foreground="#7B879B" FontSize="9.5"/>
                <TextBlock x:Name="RemoveListText" Foreground="#C7D2E3" FontSize="11.5" TextWrapping="Wrap" Margin="0,2,0,0"/>
              </StackPanel>
            </StackPanel>
          </Border>
          <Border x:Name="ProcessWarning" Background="#1FF0C674" BorderBrush="#44F0C674" BorderThickness="1" CornerRadius="10" Padding="11,8" Margin="0,12,0,0" Visibility="Collapsed">
            <TextBlock x:Name="ProcessWarningText" Foreground="#F4E3BC" FontSize="11.5" TextWrapping="Wrap"/>
          </Border>
          <Border Background="#08FFFFFF" BorderBrush="#12FFFFFF" BorderThickness="1" CornerRadius="10" Padding="11,7" Margin="0,12,0,0">
            <StackPanel>
              <CheckBox x:Name="RemoveDataCheck" Style="{StaticResource DarkCheck}" IsChecked="False" Content="Borrar también datos de usuario, índice y preferencias (DataDir)"/>
              <TextBlock x:Name="RemoveDataPath" Foreground="#8C98AC" FontSize="10.5" Margin="22,2,0,0" TextWrapping="Wrap"/>
            </StackPanel>
          </Border>
        </StackPanel>
        <StackPanel x:Name="PanelProgress" Visibility="Collapsed">
          <TextBlock Text="DESINSTALANDO" Foreground="#6EA8FE" FontSize="10" FontWeight="Bold"/>
          <TextBlock x:Name="ProgressStage" Text="Preparando desinstalación..." Foreground="#F4F6FA" FontSize="21" FontWeight="SemiBold" Margin="0,5,0,0" TextTrimming="CharacterEllipsis"/>
          <TextBlock x:Name="ProgressDetail" Text="" Foreground="#94A0B3" FontSize="11.5" Margin="0,4,0,0" TextTrimming="CharacterEllipsis"/>
          <Grid Margin="0,12,0,8">
            <Border x:Name="ProgressTrack" Height="8" CornerRadius="4" Background="#13FFFFFF">
              <Border x:Name="ProgressFill" Height="8" CornerRadius="4" Background="#6EA8FE" HorizontalAlignment="Left" Width="0"/>
            </Border>
          </Grid>
          <Grid>
            <TextBlock x:Name="ProgressPercent" Text="0%" Foreground="#6EA8FE" FontSize="12" FontWeight="SemiBold" HorizontalAlignment="Right"/>
          </Grid>
          <StackPanel x:Name="TaskList" Margin="0,12,0,0"/>
          <Border x:Name="ErrorBox" Background="#26F87171" BorderBrush="#55F87171" BorderThickness="1" CornerRadius="10" Padding="11,8" Margin="0,10,0,0" Visibility="Collapsed">
            <TextBlock x:Name="ErrorText" Foreground="#FBD5D5" FontSize="11.5" TextWrapping="Wrap"/>
          </Border>
        </StackPanel>
        <StackPanel x:Name="PanelDone" Visibility="Collapsed" HorizontalAlignment="Center" Margin="0,22,0,0">
          <Image x:Name="DoneLogo" Width="64" Height="64" HorizontalAlignment="Center" Margin="0,0,0,12" Stretch="Uniform"/>
          <Border x:Name="DoneLogoFallback" Width="64" Height="64" CornerRadius="32" Background="#58B487" HorizontalAlignment="Center" Margin="0,0,0,12" Visibility="Collapsed">
            <TextBlock Text="&#xE73E;" FontFamily="Segoe MDL2 Assets" Foreground="#0B1220" FontSize="28" HorizontalAlignment="Center" VerticalAlignment="Center"/>
          </Border>
          <TextBlock Text="DESINSTALACIÓN COMPLETADA" Foreground="#6EA8FE" FontSize="10" FontWeight="Bold" HorizontalAlignment="Center" Margin="0,0,0,6"/>
          <TextBlock Text="Spotlite se desinstaló" Foreground="#F4F6FA" FontSize="26" FontWeight="SemiBold" HorizontalAlignment="Center"/>
          <TextBlock x:Name="DoneLead" Foreground="#A6AFBF" FontSize="12.5" TextWrapping="Wrap" TextAlignment="Center" Width="480" Margin="0,8,0,0" HorizontalAlignment="Center"/>
        </StackPanel>
      </Grid>
      <Border x:Name="Footer" Grid.Row="2" BorderBrush="#12FFFFFF" BorderThickness="0,1,0,0" Background="#0C0E12" CornerRadius="0,0,16,16">
        <Grid Margin="26,0">
          <StackPanel Orientation="Horizontal" HorizontalAlignment="Right" VerticalAlignment="Center">
            <Button x:Name="CancelBtn" Content="Cancelar" Style="{StaticResource SecondaryBtn}" Margin="0,0,8,0"/>
            <Button x:Name="UninstallBtn" Content="Desinstalar" Style="{StaticResource PrimaryBtn}"/>
            <Button x:Name="RetryBtn" Content="Reintentar" Style="{StaticResource PrimaryBtn}" Visibility="Collapsed" Margin="0,0,8,0"/>
            <Button x:Name="Close2Btn" Content="Cerrar" Style="{StaticResource SecondaryBtn}" Visibility="Collapsed"/>
          </StackPanel>
        </Grid>
      </Border>
    </Grid>
  </Border>
</Window>
'@

$reader = New-Object System.Xml.XmlNodeReader ([xml]$xaml)
$script:Window = [Windows.Markup.XamlReader]::Load($reader)
function Get-El { param([string]$Name) return $script:Window.FindName($Name) }
function New-Thickness { param([double[]]$Values) if ($Values.Count -eq 1) { return [System.Windows.Thickness]::new($Values[0]) } elseif ($Values.Count -eq 2) { return [System.Windows.Thickness]::new($Values[0],$Values[1],$Values[0],$Values[1]) } elseif ($Values.Count -eq 4) { return [System.Windows.Thickness]::new($Values[0],$Values[1],$Values[2],$Values[3]) } else { throw "Grosor inválido" } }

function Set-BrandLogo {
    $hasLogo = $false
    if (-not [string]::IsNullOrWhiteSpace($script:LogoFile) -and (Test-Path -LiteralPath $script:LogoFile -PathType Leaf)) {
        try {
            $bmp = New-Object System.Windows.Media.Imaging.BitmapImage
            $bmp.BeginInit()
            $bmp.CacheOption = [System.Windows.Media.Imaging.BitmapCacheOption]::OnLoad
            $bmp.UriSource = New-Object Uri($script:LogoFile)
            $bmp.EndInit()
            $bmp.Freeze()
            foreach ($name in @("HeaderLogo", "ConfirmLogo", "DoneLogo")) { (Get-El $name).Source = $bmp }
            $hasLogo = $true
        } catch { $hasLogo = $false }
    }
    (Get-El "HeaderLogo").Visibility = if ($hasLogo) { "Visible" } else { "Collapsed" }
    (Get-El "HeaderLogoFallback").Visibility = if ($hasLogo) { "Collapsed" } else { "Visible" }
    (Get-El "ConfirmLogo").Visibility = if ($hasLogo) { "Visible" } else { "Collapsed" }
    (Get-El "ConfirmLogoFallback").Visibility = if ($hasLogo) { "Collapsed" } else { "Visible" }
    (Get-El "DoneLogo").Visibility = if ($hasLogo) { "Visible" } else { "Collapsed" }
    (Get-El "DoneLogoFallback").Visibility = if ($hasLogo) { "Collapsed" } else { "Visible" }
}

function Set-ProgressWidth {
    param([double]$Percent)
    $track = Get-El "ProgressTrack"
    $fill = Get-El "ProgressFill"
    if ($null -eq $track -or $null -eq $fill) { return }
    $width = $track.ActualWidth
    if ($width -le 0) { $width = 600 }
    $fill.Width = [Math]::Max(0, [Math]::Min($width, $width * $Percent / 100.0))
}

function Update-TaskCards {
    param([int]$ActiveCard)
    $tasks = Get-El "TaskList"
    for ($i = 0; $i -lt $tasks.Children.Count; $i++) {
        $tasks.Children[$i].Opacity = if ($ActiveCard -ge 0 -and $i -le $ActiveCard) { 1 } else { 0.45 }
    }
}

function Get-StageCard {
    param([int]$Percent)
    if ($Percent -ge 78) { return 3 }
    if ($Percent -ge 35) { return 2 }
    if ($Percent -ge 22) { return 1 }
    return 0
}

function Apply-StageLines {
    param([string[]]$Lines)
    foreach ($line in @($Lines)) {
        if ($line -match '^\s*\[STAGE\]\s*(.+?)\s*$') {
            $latest = $Matches[1]
            if ($latest -eq $script:LastStage) { continue }
            $script:LastStage = $latest
            (Get-El "ProgressStage").Text = $latest
            (Get-El "ProgressDetail").Text = Uninstaller-StageDetail -StageText $latest
            $pct = Get-UninstallerStageProgress -StageText $latest
            if ($null -ne $pct) {
                if ([int]$pct -lt $script:CurrentPct) { $pct = $script:CurrentPct }
                $script:CurrentPct = [int]$pct
                (Get-El "ProgressPercent").Text = "$($script:CurrentPct)%"
                Set-ProgressWidth $script:CurrentPct
                Update-TaskCards (Get-StageCard $script:CurrentPct)
            }
        }
    }
}

function Stop-InstallProcess {
    $proc = $script:InstallProc
    if ($null -eq $proc) { return }
    try {
        if (-not $proc.HasExited) {
            $taskkill = Join-Path $env:SystemRoot "System32\taskkill.exe"
            if (Test-Path -LiteralPath $taskkill -PathType Leaf) {
                try {
                    $psi = New-Object System.Diagnostics.ProcessStartInfo
                    $psi.FileName = $taskkill
                    $psi.Arguments = "/PID $($proc.Id) /T /F"
                    $psi.UseShellExecute = $false
                    $psi.CreateNoWindow = $true
                    $psi.RedirectStandardOutput = $true
                    $psi.RedirectStandardError = $true
                    $tk = [System.Diagnostics.Process]::Start($psi)
                    try { [void]$tk.WaitForExit(5000) } catch { }
                    try { $tk.Dispose() } catch { }
                } catch { }
            }
            try { if (-not $proc.HasExited) { $proc.Kill() } } catch { }
            try { [void]$proc.WaitForExit(5000) } catch { }
            Start-Sleep -Milliseconds 100
        }
    } catch { }
    try { $proc.Dispose() } catch { }
    $script:InstallProc = $null
}

function Schedule-SelfCleanup {
    $dirFull = ([IO.Path]::GetFullPath($script:InstallDirFull)).TrimEnd([char]92, [char]'/')
    $scriptDirFull = ([IO.Path]::GetFullPath($script:ScriptDir)).TrimEnd([char]92, [char]'/')
    if (-not $SelfCleanup -and ($scriptDirFull -ine $dirFull)) { return }
    if ($scriptDirFull -ine $dirFull) { return }
    try {
        $helper = Join-Path ([IO.Path]::GetTempPath()) ("spotlite-cleanup-" + [Guid]::NewGuid().ToString("N") + ".cmd")
        $lines = @(
            "@echo off",
            "setlocal EnableExtensions",
            "ping -n 3 127.0.0.1 >nul",
            "for %%F in (""Desinstalar Spotlite.cmd"" ""uninstaller-wizard.ps1"" ""spotlite.png"" ""uninstall.ps1"") do del /f /q ""%~1\%%~F"" >nul 2>&1",
            "rmdir ""%~1"" >nul 2>&1",
            "del /f /q ""%~f0"" >nul 2>&1"
        )
        [IO.File]::WriteAllText($helper, ($lines -join "`r`n") + "`r`n", $utf8NoBom)
        Start-Process -FilePath (Join-Path $env:SystemRoot "System32\cmd.exe") -ArgumentList ("/c """"$helper"" ""$dirFull""""") -WindowStyle Hidden -ErrorAction SilentlyContinue | Out-Null
    } catch { }
}

function Finish-UninstallSuccess {
    if ($script:InstallTimer) { $script:InstallTimer.Stop() }
    $script:CurrentPct = 100
    $script:InstallSuccess = $true
    Set-ProgressWidth 100
    (Get-El "ProgressPercent").Text = "100%"
    (Get-El "ProgressStage").Text = "Desinstalación completada."
    Update-TaskCards 3
    foreach ($child in @((Get-El "TaskList").Children)) { if ($child -is [System.Windows.Controls.Border]) { $child.Opacity = 1 } }
    (Get-El "Footer").Visibility = "Visible"
    (Get-El "CancelBtn").Visibility = "Collapsed"
    (Get-El "UninstallBtn").Visibility = "Collapsed"
    (Get-El "RetryBtn").Visibility = "Collapsed"
    (Get-El "Close2Btn").Visibility = "Visible"
    $script:Step = 2
    foreach ($name in @("PanelConfirm", "PanelProgress", "PanelDone")) { (Get-El $name).Visibility = if ($name -eq "PanelDone") { "Visible" } else { "Collapsed" } }
    $warnings = @($script:InstallWarnings | Where-Object { $_ })
    if ($warnings.Count -gt 0) {
        (Get-El "DoneLead").Text = "Spotlite se desinstaló de $($script:InstallDirFull).`n`nAvisos:`n" + ($warnings -join "`n")
    } else {
        $extra = if ($RemoveDataCheck.IsChecked) { "También se borraron los datos de $($script:DataDirFull)." } else { "Tus datos y preferencias se conservaron en $($script:DataDirFull)." }
        (Get-El "DoneLead").Text = "Spotlite se desinstaló correctamente de $($script:InstallDirFull).`n$extra"
    }
    if ($script:InstallSuccess) { Schedule-SelfCleanup }
}

function Finish-UninstallFailure {
    param([string]$Message)
    if ($script:InstallTimer) { $script:InstallTimer.Stop() }
    $script:InstallFailed = $true
    $err = Get-El "ErrorBox"
    (Get-El "ErrorText").Text = "No se pudo completar la desinstalación: $Message"
    $err.Visibility = "Visible"
    (Get-El "ProgressStage").Text = "Desinstalación detenida."
    (Get-El "Footer").Visibility = "Visible"
    (Get-El "CancelBtn").Visibility = "Collapsed"
    (Get-El "UninstallBtn").Visibility = "Collapsed"
    (Get-El "RetryBtn").Visibility = "Visible"
    (Get-El "Close2Btn").Visibility = "Visible"
}

function Get-FailureDetail {
    param([int]$ExitCode, [string]$ErrorText, [string]$OutputText)
    $parts = @()
    $errClean = ([string]$ErrorText).Trim()
    if ($errClean) { $parts += $errClean }
    $outLines = @(([string]$OutputText) -split "`r?`n" | Where-Object { $_ -and $_.Trim() -and ($_ -notmatch '^\s*\[STAGE\]') })
    if ($outLines.Count -gt 0) {
        $tail = @($outLines | Select-Object -Last 8) -join "`n"
        if (-not $tail.Contains($errClean)) { $parts += $tail }
    }
    if ($parts.Count -eq 0) { return "código de salida $ExitCode (sin detalle)." }
    $detail = ($parts -join "`n").Trim()
    if ($detail.Length -gt 1500) { $detail = $detail.Substring(0, 1500) + "..." }
    return $detail
}

function Update-InstallProgress {
    $proc = $script:InstallProc
    if ($null -eq $proc) { return }
    Apply-StageLines @(Read-StageText -Path $script:TempStageLog)
    if ($proc.HasExited) {
        if ($script:InstallTimer) { $script:InstallTimer.Stop() }
        try { $proc.WaitForExit() } catch { }
        try { $proc.Refresh() } catch { }
        Apply-StageLines @(Read-StageText -Path $script:TempStageLog)
        $exitCode = $proc.ExitCode
        if ($null -eq $exitCode) { $exitCode = 1 }
        $outText = Read-TextGroup -Path $script:TempOutLog
        $errText = Read-TextGroup -Path $script:TempErrLog
        $script:InstallOutput = $outText
        $script:InstallWarnings = @((([string]$outText) + "`n" + ([string]$errText)) -split "`r?`n" | Where-Object { $_ -match 'ADVERTENCIA|Se conservan|No se pudo|Write-Warning|warning' })
        if ([int]$exitCode -eq 0) {
            Finish-UninstallSuccess
        } else {
            Finish-UninstallFailure (Get-FailureDetail -ExitCode ([int]$exitCode) -ErrorText $errText -OutputText $outText)
        }
    }
}

function Start-Uninstall {
    if ($script:InstallTimer) { $script:InstallTimer.Stop() }
    Stop-InstallProcess
    $script:InstallFailed = $false
    $script:InstallSuccess = $false
    $script:LastStage = ""
    $script:CurrentPct = 0
    $script:InstallOutput = ""
    $script:InstallWarnings = @()
    (Get-El "ErrorBox").Visibility = "Collapsed"
    $script:TempStageLog = Join-Path ([IO.Path]::GetTempPath()) ("spotlite-uninst-" + [Guid]::NewGuid().ToString("N") + ".stage.log")
    $script:TempOutLog = Join-Path ([IO.Path]::GetTempPath()) ("spotlite-uninst-" + [Guid]::NewGuid().ToString("N") + ".out.log")
    $script:TempErrLog = Join-Path ([IO.Path]::GetTempPath()) ("spotlite-uninst-" + [Guid]::NewGuid().ToString("N") + ".err.log")
    $script:TempFiles.Add($script:TempStageLog)
    $script:TempFiles.Add($script:TempOutLog)
    $script:TempFiles.Add($script:TempErrLog)

    (Get-El "CancelBtn").Visibility = "Collapsed"
    (Get-El "UninstallBtn").Visibility = "Collapsed"
    (Get-El "RetryBtn").Visibility = "Collapsed"
    (Get-El "Close2Btn").Visibility = "Collapsed"
    (Get-El "Footer").Visibility = "Visible"
    (Get-El "PanelConfirm").Visibility = "Collapsed"
    (Get-El "PanelDone").Visibility = "Collapsed"
    (Get-El "PanelProgress").Visibility = "Visible"
    Set-ProgressWidth 0
    (Get-El "ProgressPercent").Text = "0%"
    (Get-El "ProgressStage").Text = "Iniciando desinstalación..."
    (Get-El "ProgressDetail").Text = ""
    $tasks = Get-El "TaskList"; $tasks.Children.Clear()
    $texts = @(
        @("Quitar inicio automático", $(if ($SkipTask) { "Omitido (-SkipTask)" } else { "Tarea: $TaskName" })),
        @("Cerrar procesos activos", $(if (@($script:ProcessIds).Count -gt 0) { "PIDs: $((@($script:ProcessIds)) -join ', ')" } else { "No hay procesos activos" })),
        @("Quitar binarios y accesos", $script:InstallDirFull),
        @("Borrar datos de usuario", $(if ($RemoveDataCheck.IsChecked) { $script:DataDirFull } else { "Se conservan" }))
    )
    foreach ($t in $texts) {
        $b = New-Object System.Windows.Controls.Border
        $b.Background = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#09FFFFFF"))
        $b.CornerRadius = New-Object System.Windows.CornerRadius 10
        $b.Padding = New-Thickness 10,8
        $b.Margin = New-Thickness 0,0,0,6
        $b.Opacity = 0.45
        $sp = New-Object System.Windows.Controls.StackPanel
        $a = New-Object System.Windows.Controls.TextBlock; $a.Text = $t[0]; $a.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#DFE6F1")); $a.FontSize = 12
        $s = New-Object System.Windows.Controls.TextBlock; $s.Text = $t[1]; $s.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#7B879B")); $s.FontSize = 10.5; $s.Margin = New-Thickness 0,1,0,0; $s.TextTrimming = "CharacterEllipsis"
        [void]$sp.Children.Add($a); [void]$sp.Children.Add($s)
        $b.Child = $sp
        [void]$tasks.Children.Add($b)
    }
    $script:Step = 1
    $uninstaller = Join-Path $script:ScriptDir "uninstall.ps1"
    $psExe = Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"
    if (-not (Test-Path -LiteralPath $psExe)) { $psExe = "powershell.exe" }
    $argsList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $uninstaller, "-InstallDir", $script:InstallDirFull, "-TaskName", $TaskName, "-StageLogPath", $script:TempStageLog)
    if ($SkipTask) { $argsList += "-SkipTask" }
    if ($RemoveDataCheck.IsChecked) { $argsList += "-PurgeData" }
    $quoted = @()
    foreach ($a in $argsList) { $quoted += if ($a -match '\s|"') { '"' + ($a -replace '"','\"') + '"' } else { $a } }
    $script:InstallProc = Start-Process -FilePath $psExe -ArgumentList ($quoted -join " ") -WindowStyle Hidden -PassThru -RedirectStandardOutput $script:TempOutLog -RedirectStandardError $script:TempErrLog
    try { $null = $script:InstallProc.Handle } catch { }
    $timer = New-Object System.Windows.Threading.DispatcherTimer
    $timer.Interval = New-Object System.TimeSpan 0,0,0,0,150
    $timer.Add_Tick({ Update-InstallProgress })
    $script:InstallTimer = $timer
    $timer.Start()
}

function Stop-ChildAndCleanup {
    Stop-InstallProcess
}

Set-BrandLogo
(Get-El "VersionBadge").Text = "v$($script:Version)"
(Get-El "InstallDirText").Text = $script:InstallDirFull
(Get-El "DataDirText").Text = $script:DataDirFull
$taskText = if ($SkipTask) { "inicio automático (omitido en esta ejecución)" } else { "tarea programada '$TaskName'" }
(Get-El "RemoveListText").Text = "Binarios spotlite.exe y spotlite-cli.exe, $taskText, $(Get-ShortcutLabel $script:ShortcutPaths.Count) y los archivos propios del desinstalador."
(Get-El "RemoveDataPath").Text = $script:DataDirFull
if (@($script:ProcessIds).Count -gt 0) {
    $pidList = (@($script:ProcessIds) -join ", ")
    (Get-El "ProcessWarning").Visibility = "Visible"
    (Get-El "ProcessWarningText").Text = "Spotlite está en ejecución (PID $pidList). Se cerrará automáticamente al desinstalar."
}

(Get-El "CloseBtn").Add_Click({ $script:Window.Close() })
(Get-El "TitleBar").Add_MouseLeftButtonDown({ param($s,$e) if ($e.ButtonState -eq "Pressed") { try { $script:Window.DragMove() } catch {} } })
(Get-El "CancelBtn").Add_Click({ $script:Window.Close() })
(Get-El "UninstallBtn").Add_Click({ Start-Uninstall })
(Get-El "RetryBtn").Add_Click({
    if ($script:Step -eq 1 -and $script:InstallFailed) {
        $script:InstallFailed = $false
        (Get-El "ErrorBox").Visibility = "Collapsed"
        Start-Uninstall
    }
})
(Get-El "Close2Btn").Add_Click({
    if ($script:Step -eq 1 -and $script:InstallFailed) { $script:Window.Close() } else { $script:Window.Close() }
})
$script:Window.Add_Closing({
    param($sender, $e)
    if ($script:InstallProc -and -not $script:InstallProc.HasExited) {
        $answer = [System.Windows.MessageBox]::Show(
            $script:Window,
            "La desinstalación sigue en curso. ¿Quieres cerrar el asistente y cancelar la desinstalación?",
            "Desinstalar Spotlite",
            [System.Windows.MessageBoxButton]::YesNo,
            [System.Windows.MessageBoxImage]::Warning)
        if ($answer -ne [System.Windows.MessageBoxResult]::Yes) { $e.Cancel = $true; return }
        Stop-InstallProcess
    }
})
$script:Window.Add_Closed({
    if ($script:InstallTimer) { $script:InstallTimer.Stop() }
    Stop-ChildAndCleanup
    Start-Sleep -Milliseconds 120
    foreach ($f in $script:TempFiles) {
        for ($attempt = 0; $attempt -lt 3; $attempt++) {
            if (-not (Test-Path -LiteralPath $f)) { break }
            Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $f) { Start-Sleep -Milliseconds 80 }
        }
    }
})

if (-not [string]::IsNullOrWhiteSpace($SmokeSummaryProbe)) {
    $script:Window.Close()
    return
}
[void]$script:Window.ShowDialog()
