#Requires -Version 5.1
# Uso: installer-wizard.ps1 -LogoPath <spotlite.png> -SmokeSummaryProbe <archivo>
<#
.SYNOPSIS
  Asistente gráfico de instalación de Spotlite (WPF, sin dependencias externas).

.DESCRIPTION
  Experiencia visual para usuario final: bienvenida, carpetas a indexar (multi-root),
  perfil de exclusiones, ubicación de programas/datos, opciones de inicio y accesos
  directos, resumen, progreso y pantalla final. Ejecuta install-release.ps1 en segundo
  plano con un JSON temporal; no requiere escribir comandos.
#>
[CmdletBinding()]
param(
    [string]$ScreenshotPath = "",
    [int]$ScreenshotStep = -1,
    [string]$SmokeInstallConfig = "",
    [string]$SourceDir = "",
    [string]$Version = "",
    [string]$LogoPath = "",
    [string]$VersionProbePath = "",
    [string]$SmokeSummaryProbe = "",
    [string]$SmokeProgressProbe = "",
    [switch]$SmokeTest
)

$ErrorActionPreference = "Stop"
$script:ScriptsDir = $PSScriptRoot
$script:SmokeInstallConfig = $SmokeInstallConfig
$script:SourceDir = $SourceDir
$script:InstallReleasePath = Join-Path $PSScriptRoot "install-release.ps1"
$script:Step = 0
$script:TempFiles = New-Object System.Collections.Generic.List[string]
$script:InstallProc = $null
$script:InstallTimer = $null
$script:InstallStarted = $null
$script:LastStage = ""
$script:InstallFailed = $false
$script:TempStageLog = ""
$script:CurrentPct = 0
$script:ProgressCard = -1
$script:Window = $null
$script:KnownHiddenDirs = @(
    ".git", ".svn", ".hg", ".vscode", ".idea", ".cache", ".cargo", ".github",
    ".vs", ".next", ".nuxt", ".venv", ".gradle", ".yarn", ".npm", ".parcel-cache",
    ".turbo", ".vercel", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".svelte-kit",
    ".output", ".pnpm-store"
)

Add-Type -AssemblyName PresentationFramework
Add-Type -AssemblyName PresentationCore
Add-Type -AssemblyName WindowsBase
Add-Type -AssemblyName System.Windows.Forms

function Resolve-WizardVersion {
    param([string]$Requested)
    if (-not [string]::IsNullOrWhiteSpace($Requested)) { return $Requested.Trim() }
    $setupExe = Join-Path $PSScriptRoot "SpotliteSetup.exe"
    if (Test-Path -LiteralPath $setupExe -PathType Leaf) {
        try {
            $info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($setupExe)
            if (-not [string]::IsNullOrWhiteSpace($info.ProductVersion)) { return $info.ProductVersion.Trim() }
        } catch { }
    }
    $cargoToml = Join-Path (Split-Path -Parent $PSScriptRoot) "Cargo.toml"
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
$script:Version = Resolve-WizardVersion $Version
$script:LogoFile = ""
if (-not [string]::IsNullOrWhiteSpace($LogoPath) -and (Test-Path -LiteralPath $LogoPath -PathType Leaf)) {
    $script:LogoFile = [IO.Path]::GetFullPath($LogoPath)
} else {
    $logoBeside = Join-Path $PSScriptRoot "spotlite.png"
    if (Test-Path -LiteralPath $logoBeside -PathType Leaf) { $script:LogoFile = [IO.Path]::GetFullPath($logoBeside) }
}
if (-not [string]::IsNullOrWhiteSpace($VersionProbePath)) {
    try {
        $probeDir = Split-Path -Parent $VersionProbePath
        if ($probeDir -and -not (Test-Path -LiteralPath $probeDir)) { [void][IO.Directory]::CreateDirectory($probeDir) }
        [IO.File]::WriteAllText($VersionProbePath, $script:Version, (New-Object System.Text.UTF8Encoding($false)))
    } catch { }
}

function Test-IsAbsoluteWindowsPath {
    param([string]$Path)
    if ([string]::IsNullOrWhiteSpace($Path)) { return $false }
    $p = $Path.Trim()
    if ($p.Length -ge 3 -and $p[0] -match '^[A-Za-z]$' -and $p[1] -eq ':' -and ($p[2] -eq [char]92 -or $p[2] -eq '/')) {
        return $true
    }
    if ($p.Length -ge 5 -and $p[0] -eq [char]92 -and $p[1] -eq [char]92) {
        $parts = $p.Substring(2).Split([char[]]@([char]92, [char]'/'), 3)
        return ($parts.Length -ge 2 -and $parts[0].Length -gt 0 -and $parts[1].Length -gt 0)
    }
    return $false
}

$docs = [Environment]::GetFolderPath("MyDocuments")
if ([string]::IsNullOrWhiteSpace($docs)) { $docs = Join-Path $env:USERPROFILE "Documents" }
$script:DefaultDocumentsExists = Test-Path -LiteralPath $docs -PathType Container
$defaultInstallDir = Join-Path $env:LOCALAPPDATA "spotlite\bin"
$defaultDataDir = Join-Path $env:LOCALAPPDATA "spotlite"
$pointerDataDir = Join-Path $defaultDataDir "data-dir.txt"
if (Test-Path -LiteralPath $pointerDataDir -PathType Leaf) {
    try {
        $rawPointer = [IO.File]::ReadAllText($pointerDataDir, [Text.Encoding]::UTF8).TrimStart([char]0xFEFF).Trim()
        if (Test-IsAbsoluteWindowsPath $rawPointer) {
            $defaultDataDir = ([IO.Path]::GetFullPath($rawPointer)).TrimEnd([char]92, [char]'/')
        }
    } catch { }
}

function New-DefaultState {
    $folders = New-Object System.Collections.ArrayList
    if ($script:DefaultDocumentsExists) {
        [void]$folders.Add([pscustomobject]@{ Name = "Documentos"; Path = $docs; Recommended = $true })
    }
    return @{
        Folders = $folders
        ExclusionsMode = "balanced"
        Custom = @{ build = $true; deps = $true; temp = $true; bins = $true }
        ExtraDirs = New-Object System.Collections.ArrayList
        ExtraSuffixes = New-Object System.Collections.ArrayList
        Options = @{ autostart = $true; launch = $true; startMenu = $true; desktop = $false }
        InstallDir = $defaultInstallDir
        DataDir = $defaultDataDir
    }
}
$script:State = New-DefaultState

$xaml = @'
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
        xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
        Title="Instalador de Spotlite" Width="960" Height="680"
        WindowStyle="None" AllowsTransparency="True" Background="Transparent"
        ResizeMode="NoResize" WindowStartupLocation="CenterScreen"
        FontFamily="Segoe UI Variable Text, Segoe UI" FontSize="13">
  <Window.Resources>
    <SolidColorBrush x:Key="TextBrush" Color="#EEF0F4"/>
    <SolidColorBrush x:Key="DimBrush" Color="#94A0B3"/>
    <SolidColorBrush x:Key="AccentBrush" Color="#6EA8FE"/>
    <Style x:Key="PrimaryBtn" TargetType="Button">
      <Setter Property="Foreground" Value="#0A1322"/>
      <Setter Property="Background" Value="#6EA8FE"/>
      <Setter Property="FontWeight" Value="SemiBold"/>
      <Setter Property="FontSize" Value="12"/>
      <Setter Property="Height" Value="35"/>
      <Setter Property="Padding" Value="16,0"/>
      <Setter Property="Cursor" Value="Hand"/>
      <Setter Property="Template">
        <Setter.Value>
          <ControlTemplate TargetType="Button">
            <Border x:Name="b" Background="{TemplateBinding Background}" CornerRadius="9" Padding="{TemplateBinding Padding}">
              <ContentPresenter HorizontalAlignment="Center" VerticalAlignment="Center"/>
            </Border>
            <ControlTemplate.Triggers>
              <Trigger Property="IsMouseOver" Value="True"><Setter TargetName="b" Property="Background" Value="#88B9FF"/></Trigger>
              <Trigger Property="IsEnabled" Value="False"><Setter TargetName="b" Property="Opacity" Value="0.4"/></Trigger>
            </ControlTemplate.Triggers>
          </ControlTemplate>
        </Setter.Value>
      </Setter>
    </Style>
    <Style x:Key="SecondaryBtn" TargetType="Button">
      <Setter Property="Foreground" Value="#E2E8F2"/>
      <Setter Property="Background" Value="#14FFFFFF"/>
      <Setter Property="FontSize" Value="12"/>
      <Setter Property="Height" Value="35"/>
      <Setter Property="Padding" Value="14,0"/>
      <Setter Property="Cursor" Value="Hand"/>
      <Setter Property="Template">
        <Setter.Value>
          <ControlTemplate TargetType="Button">
            <Border x:Name="b" Background="{TemplateBinding Background}" BorderBrush="#1FFFFFFF" BorderThickness="1" CornerRadius="9" Padding="{TemplateBinding Padding}">
              <ContentPresenter HorizontalAlignment="Center" VerticalAlignment="Center"/>
            </Border>
            <ControlTemplate.Triggers>
              <Trigger Property="IsMouseOver" Value="True"><Setter TargetName="b" Property="Background" Value="#26FFFFFF"/></Trigger>
              <Trigger Property="IsEnabled" Value="False"><Setter TargetName="b" Property="Opacity" Value="0.4"/></Trigger>
            </ControlTemplate.Triggers>
          </ControlTemplate>
        </Setter.Value>
      </Setter>
    </Style>
    <Style x:Key="GhostBtn" TargetType="Button">
      <Setter Property="Foreground" Value="#C8D3E5"/>
      <Setter Property="Background" Value="Transparent"/>
      <Setter Property="FontSize" Value="12"/>
      <Setter Property="Height" Value="35"/>
      <Setter Property="Padding" Value="10,0"/>
      <Setter Property="Cursor" Value="Hand"/>
      <Setter Property="Template">
        <Setter.Value>
          <ControlTemplate TargetType="Button">
            <Border x:Name="b" Background="{TemplateBinding Background}" CornerRadius="9" Padding="{TemplateBinding Padding}">
              <ContentPresenter HorizontalAlignment="Center" VerticalAlignment="Center"/>
            </Border>
            <ControlTemplate.Triggers>
              <Trigger Property="IsMouseOver" Value="True"><Setter TargetName="b" Property="Background" Value="#12FFFFFF"/></Trigger>
              <Trigger Property="IsEnabled" Value="False"><Setter TargetName="b" Property="Opacity" Value="0.35"/></Trigger>
            </ControlTemplate.Triggers>
          </ControlTemplate>
        </Setter.Value>
      </Setter>
    </Style>
    <Style x:Key="LinkBtn" TargetType="Button">
      <Setter Property="Foreground" Value="#6EA8FE"/>
      <Setter Property="Background" Value="Transparent"/>
      <Setter Property="FontSize" Value="11"/>
      <Setter Property="Padding" Value="5,3"/>
      <Setter Property="Cursor" Value="Hand"/>
      <Setter Property="Template">
        <Setter.Value>
          <ControlTemplate TargetType="Button">
            <Border x:Name="b" Background="{TemplateBinding Background}" CornerRadius="6" Padding="{TemplateBinding Padding}">
              <ContentPresenter/>
            </Border>
            <ControlTemplate.Triggers>
              <Trigger Property="IsMouseOver" Value="True"><Setter TargetName="b" Property="Background" Value="#1F6EA8FE"/></Trigger>
            </ControlTemplate.Triggers>
          </ControlTemplate>
        </Setter.Value>
      </Setter>
    </Style>
    <Style x:Key="CardRadio" TargetType="RadioButton">
      <Setter Property="Foreground" Value="#EEF0F4"/>
      <Setter Property="Cursor" Value="Hand"/>
      <Setter Property="Template">
        <Setter.Value>
          <ControlTemplate TargetType="RadioButton">
            <Border x:Name="card" Background="#09FFFFFF" BorderBrush="#14FFFFFF" BorderThickness="1" CornerRadius="12" Padding="11,9" Margin="0,0,0,5">
              <Grid>
                <Grid.ColumnDefinitions>
                  <ColumnDefinition Width="Auto"/>
                  <ColumnDefinition Width="*"/>
                </Grid.ColumnDefinitions>
                <Border x:Name="dot" Width="15" Height="15" CornerRadius="7.5" BorderBrush="#738196" BorderThickness="1.5" VerticalAlignment="Top" Margin="0,3,10,0"/>
                <ContentPresenter Grid.Column="1"/>
              </Grid>
            </Border>
            <ControlTemplate.Triggers>
              <Trigger Property="IsChecked" Value="True">
                <Setter TargetName="card" Property="Background" Value="#176EA8FE"/>
                <Setter TargetName="card" Property="BorderBrush" Value="#6B6EA8FE"/>
                <Setter TargetName="dot" Property="Background" Value="#6EA8FE"/>
                <Setter TargetName="dot" Property="BorderBrush" Value="#6EA8FE"/>
              </Trigger>
            </ControlTemplate.Triggers>
          </ControlTemplate>
        </Setter.Value>
      </Setter>
    </Style>
    <Style x:Key="DarkCheck" TargetType="CheckBox">
      <Setter Property="Foreground" Value="#E6ECF6"/>
      <Setter Property="FontSize" Value="11.5"/>
      <Setter Property="Margin" Value="0,3"/>
      <Setter Property="Template">
        <Setter.Value>
          <ControlTemplate TargetType="CheckBox">
            <StackPanel Orientation="Horizontal">
              <Border x:Name="box" Width="16" Height="16" CornerRadius="4" BorderBrush="#4DFFFFFF" BorderThickness="1" Background="#12000000" VerticalAlignment="Center" Margin="0,0,8,0">
                <TextBlock x:Name="mark" Text="&#xE73E;" FontFamily="Segoe MDL2 Assets" FontSize="10" Foreground="#0A1322" HorizontalAlignment="Center" VerticalAlignment="Center" Visibility="Collapsed"/>
              </Border>
              <ContentPresenter VerticalAlignment="Center"/>
            </StackPanel>
            <ControlTemplate.Triggers>
              <Trigger Property="IsChecked" Value="True">
                <Setter TargetName="box" Property="Background" Value="#6EA8FE"/>
                <Setter TargetName="box" Property="BorderBrush" Value="#6EA8FE"/>
                <Setter TargetName="mark" Property="Visibility" Value="Visible"/>
              </Trigger>
            </ControlTemplate.Triggers>
          </ControlTemplate>
        </Setter.Value>
      </Setter>
    </Style>
    <Style x:Key="Switch" TargetType="CheckBox">
      <Setter Property="Cursor" Value="Hand"/>
      <Setter Property="Template">
        <Setter.Value>
          <ControlTemplate TargetType="CheckBox">
            <Grid Width="34" Height="19">
              <Border x:Name="track" CornerRadius="9.5" Background="#22FFFFFF" BorderBrush="#16FFFFFF" BorderThickness="1"/>
              <Ellipse x:Name="thumb" Width="13" Height="13" Fill="#C4CCDA" HorizontalAlignment="Left" Margin="3,0,0,0"/>
            </Grid>
            <ControlTemplate.Triggers>
              <Trigger Property="IsChecked" Value="True">
                <Setter TargetName="track" Property="Background" Value="#6EA8FE"/>
                <Setter TargetName="track" Property="BorderBrush" Value="#6EA8FE"/>
                <Setter TargetName="thumb" Property="HorizontalAlignment" Value="Right"/>
                <Setter TargetName="thumb" Property="Margin" Value="0,0,3,0"/>
                <Setter TargetName="thumb" Property="Fill" Value="#0B1220"/>
              </Trigger>
            </ControlTemplate.Triggers>
          </ControlTemplate>
        </Setter.Value>
      </Setter>
    </Style>
    <Style x:Key="DarkText" TargetType="TextBox">
      <Setter Property="Foreground" Value="#EEF0F4"/>
      <Setter Property="Background" Value="#22000000"/>
      <Setter Property="BorderBrush" Value="#26FFFFFF"/>
      <Setter Property="BorderThickness" Value="1"/>
      <Setter Property="Padding" Value="8,5"/>
      <Setter Property="FontSize" Value="11.5"/>
      <Setter Property="CaretBrush" Value="#6EA8FE"/>
    </Style>
    <Style x:Key="TypePill" TargetType="RadioButton">
      <Setter Property="Foreground" Value="#C4CCDA"/>
      <Setter Property="Background" Value="#14FFFFFF"/>
      <Setter Property="FontSize" Value="11"/>
      <Setter Property="Cursor" Value="Hand"/>
      <Setter Property="Margin" Value="4,0,0,0"/>
      <Setter Property="Template">
        <Setter.Value>
          <ControlTemplate TargetType="RadioButton">
            <Border x:Name="pill" Background="{TemplateBinding Background}" BorderBrush="#26FFFFFF" BorderThickness="1" CornerRadius="8" Padding="9,0" Height="32">
              <ContentPresenter HorizontalAlignment="Center" VerticalAlignment="Center"/>
            </Border>
            <ControlTemplate.Triggers>
              <Trigger Property="IsChecked" Value="True">
                <Setter TargetName="pill" Property="Background" Value="#296EA8FE"/>
                <Setter TargetName="pill" Property="BorderBrush" Value="#6EA8FE"/>
                <Setter Property="Foreground" Value="#F4F6FA"/>
                <Setter Property="FontWeight" Value="SemiBold"/>
              </Trigger>
              <Trigger Property="IsMouseOver" Value="True">
                <Setter TargetName="pill" Property="BorderBrush" Value="#4D6EA8FE"/>
              </Trigger>
            </ControlTemplate.Triggers>
          </ControlTemplate>
        </Setter.Value>
      </Setter>
    </Style>
    <Style x:Key="StepLabel" TargetType="TextBlock">
      <Setter Property="Foreground" Value="#929DB0"/>
      <Setter Property="FontSize" Value="12"/>
      <Setter Property="VerticalAlignment" Value="Center"/>
    </Style>
  </Window.Resources>

  <Border CornerRadius="16" Background="#181B22" BorderBrush="#24FFFFFF" BorderThickness="1">
    <Grid>
      <Grid.RowDefinitions>
        <RowDefinition Height="42"/>
        <RowDefinition Height="*"/>
      </Grid.RowDefinitions>
      <!-- Barra de titulo -->
      <Border x:Name="TitleBar" Grid.Row="0" Background="#101217" BorderBrush="#12FFFFFF" BorderThickness="0,0,0,1" CornerRadius="16,16,0,0">
        <Grid Margin="15,0,8,0">
          <StackPanel Orientation="Horizontal" VerticalAlignment="Center">
            <Image x:Name="TitleLogo" Width="22" Height="22" Stretch="Uniform" Visibility="Collapsed"/>
            <Border x:Name="TitleLogoFallback" Width="22" Height="22" CornerRadius="7" Background="#6EA8FE">
              <TextBlock Text="&#xE721;" FontFamily="Segoe MDL2 Assets" FontSize="12" Foreground="#0B1220" HorizontalAlignment="Center" VerticalAlignment="Center"/>
            </Border>
            <TextBlock Text="Instalador de Spotlite" Foreground="#C4CCDA" FontSize="11.5" Margin="9,0,0,0" VerticalAlignment="Center"/>
            <Border Background="#0DFFFFFF" BorderBrush="#12FFFFFF" BorderThickness="1" CornerRadius="9" Margin="9,0,0,0" Padding="7,2">
              <TextBlock x:Name="VersionBadge" Text="v0.1.0" Foreground="#7B879B" FontSize="9.5"/>
            </Border>
          </StackPanel>
          <Button x:Name="CloseBtn" Content="&#xE8BB;" FontFamily="Segoe MDL2 Assets" Style="{StaticResource GhostBtn}" Width="30" Height="26" HorizontalAlignment="Right" VerticalAlignment="Center" BorderThickness="0"/>
        </Grid>
      </Border>
      <Grid Grid.Row="1">
        <Grid.ColumnDefinitions>
          <ColumnDefinition Width="246"/>
          <ColumnDefinition Width="*"/>
        </Grid.ColumnDefinitions>
        <!-- Barra lateral -->
        <Border Grid.Column="0" CornerRadius="0,0,0,16" Background="#141820" BorderBrush="#10FFFFFF" BorderThickness="0,0,1,0">
          <Grid Margin="20,22,14,16">
            <Grid.RowDefinitions>
              <RowDefinition Height="Auto"/>
              <RowDefinition Height="Auto"/>
              <RowDefinition Height="*"/>
              <RowDefinition Height="Auto"/>
            </Grid.RowDefinitions>
            <StackPanel Grid.Row="0" Orientation="Horizontal">
              <Image x:Name="SidebarLogo" Width="34" Height="34" Stretch="Uniform" Visibility="Collapsed"/>
              <Border x:Name="SidebarLogoFallback" Width="34" Height="34" CornerRadius="10" Background="#6EA8FE">
                <TextBlock Text="&#xE721;" FontFamily="Segoe MDL2 Assets" FontSize="17" Foreground="#0B1220" HorizontalAlignment="Center" VerticalAlignment="Center"/>
              </Border>
              <TextBlock Text="Spotlite" Foreground="#F4F6FA" FontSize="19" FontWeight="SemiBold" VerticalAlignment="Center" Margin="10,0,0,0"/>
            </StackPanel>
            <TextBlock Grid.Row="1" Text="Encuentra cualquier archivo&#x0a;sin abrir el Explorador." Foreground="#8D99AD" FontSize="11.5" LineHeight="18" Margin="0,9,0,25"/>
            <StackPanel Grid.Row="2" x:Name="StepsPanel"/>
            <Border Grid.Row="3" Background="#09FFFFFF" BorderBrush="#12FFFFFF" BorderThickness="1" CornerRadius="11" Padding="11,10">
              <StackPanel Orientation="Horizontal">
                <TextBlock Text="&#xE72E;" FontFamily="Segoe MDL2 Assets" FontSize="14" Foreground="#6EA8FE" VerticalAlignment="Top" Margin="0,2,8,0"/>
                <StackPanel Width="168">
                  <TextBlock Text="Tus archivos, en tu PC." Foreground="#E2E8F2" FontSize="11" FontWeight="SemiBold"/>
                  <TextBlock Text="Spotlite no sube nada a Internet ni necesita una cuenta." Foreground="#8D99AD" FontSize="10.5" TextWrapping="Wrap" Margin="0,2,0,0"/>
                </StackPanel>
              </StackPanel>
            </Border>
          </Grid>
        </Border>

        <!-- Panel principal -->
        <Grid Grid.Column="1">
          <Grid.RowDefinitions>
            <RowDefinition Height="*"/>
            <RowDefinition Height="Auto"/>
          </Grid.RowDefinitions>
          <ScrollViewer Grid.Row="0" x:Name="ContentScroll" VerticalScrollBarVisibility="Auto" Padding="32,24,30,12">
            <Grid MaxWidth="620" HorizontalAlignment="Left">
              <!-- 0 Bienvenida -->
              <StackPanel x:Name="PanelWelcome">
                <StackPanel Orientation="Horizontal" Margin="0,0,0,18">
                  <Image x:Name="WelcomeLogo" Width="70" Height="70" Stretch="Uniform" Visibility="Collapsed"/>
                  <Border x:Name="WelcomeLogoFallback" Width="70" Height="70" CornerRadius="20" Background="#6EA8FE">
                    <TextBlock Text="&#xE721;" FontFamily="Segoe MDL2 Assets" FontSize="30" Foreground="#0A1324" HorizontalAlignment="Center" VerticalAlignment="Center"/>
                  </Border>
                  <StackPanel Margin="16,0,0,0" VerticalAlignment="Center" Width="470">
                    <TextBlock Text="BIENVENIDO" Foreground="#6EA8FE" FontSize="10" FontWeight="Bold" Margin="0,0,0,6"/>
                    <TextBlock Text="Tu buscador, listo en menos de un minuto." Foreground="#F4F6FA" FontSize="24" FontWeight="SemiBold" TextWrapping="Wrap"/>
                    <TextBlock Text="Spotlite abre con Alt + Space y encuentra tus archivos al instante. Elige qué incluir y nosotros hacemos el resto." Foreground="#B3BFD2" FontSize="12" TextWrapping="Wrap" Margin="0,6,0,0"/>
                  </StackPanel>
                </StackPanel>
                <UniformGrid Columns="3">
                  <Border Background="#09FFFFFF" BorderBrush="#12FFFFFF" BorderThickness="1" CornerRadius="12" Padding="11" Margin="0,0,8,0">
                    <StackPanel>
                      <Border Width="27" Height="27" CornerRadius="8" Background="#206EA8FE" HorizontalAlignment="Left" Margin="0,0,0,8">
                        <TextBlock Text="&#xE945;" FontFamily="Segoe MDL2 Assets" Foreground="#6EA8FE" FontSize="14" HorizontalAlignment="Center" VerticalAlignment="Center"/>
                      </Border>
                      <TextBlock Text="Búsqueda instantánea" Foreground="#F0F4FA" FontSize="11.5" FontWeight="SemiBold"/>
                      <TextBlock Text="Escribe unas letras y abre el archivo sin navegar carpetas." Foreground="#9BA8BC" FontSize="10.2" TextWrapping="Wrap" Margin="0,4,0,0"/>
                    </StackPanel>
                  </Border>
                  <Border Background="#09FFFFFF" BorderBrush="#12FFFFFF" BorderThickness="1" CornerRadius="12" Padding="11" Margin="0,0,8,0">
                    <StackPanel>
                      <Border Width="27" Height="27" CornerRadius="8" Background="#206EA8FE" HorizontalAlignment="Left" Margin="0,0,0,8">
                        <TextBlock Text="&#xEA18;" FontFamily="Segoe MDL2 Assets" Foreground="#6EA8FE" FontSize="14" HorizontalAlignment="Center" VerticalAlignment="Center"/>
                      </Border>
                      <TextBlock Text="Todo queda en tu PC" Foreground="#F0F4FA" FontSize="11.5" FontWeight="SemiBold"/>
                      <TextBlock Text="Sin cuenta, sin nube y sin conexión obligatoria." Foreground="#9BA8BC" FontSize="10.2" TextWrapping="Wrap" Margin="0,4,0,0"/>
                    </StackPanel>
                  </Border>
                  <Border Background="#09FFFFFF" BorderBrush="#12FFFFFF" BorderThickness="1" CornerRadius="12" Padding="11">
                    <StackPanel>
                      <Border Width="27" Height="27" CornerRadius="8" Background="#206EA8FE" HorizontalAlignment="Left" Margin="0,0,0,8">
                        <TextBlock Text="&#xE713;" FontFamily="Segoe MDL2 Assets" Foreground="#6EA8FE" FontSize="14" HorizontalAlignment="Center" VerticalAlignment="Center"/>
                      </Border>
                      <TextBlock Text="A tu manera" Foreground="#F0F4FA" FontSize="11.5" FontWeight="SemiBold"/>
                      <TextBlock Text="Elige carpetas y qué omitir; puedes cambiarlo cuando quieras." Foreground="#9BA8BC" FontSize="10.2" TextWrapping="Wrap" Margin="0,4,0,0"/>
                    </StackPanel>
                  </Border>
                </UniformGrid>
                <Border Background="#0BFFFFFF" BorderBrush="#14FFFFFF" BorderThickness="1" CornerRadius="12" Padding="10,8" Margin="0,12,0,0">
                  <StackPanel>
                    <Border Background="#26000000" BorderBrush="#14FFFFFF" BorderThickness="1" CornerRadius="8" Padding="9,6">
                      <StackPanel Orientation="Horizontal">
                        <TextBlock Text="&#xE721;" FontFamily="Segoe MDL2 Assets" Foreground="#6EA8FE" FontSize="12" VerticalAlignment="Center"/>
                        <TextBlock x:Name="PreviewQuery" Text="presupuesto" Foreground="#EEF3FB" FontSize="11.5" Margin="8,0,0,0" VerticalAlignment="Center"/>
                        <Border BorderBrush="#6EA8FE" BorderThickness="1.5,0,0,0" Height="13" Margin="2,0,0,0"/>
                        <TextBlock Text="Alt + Space" Foreground="#C9D3E3" FontSize="9.5" Background="#0AFFFFFF" Padding="6,2" Margin="8,0,0,0"/>
                      </StackPanel>
                    </Border>
                    <StackPanel Orientation="Horizontal" Margin="7,5,0,0">
                      <TextBlock Text="&#xE7C3;" FontFamily="Segoe MDL2 Assets" Foreground="#AEBBD0" FontSize="11" VerticalAlignment="Center"/>
                      <TextBlock Text="Presupuesto 2026.pdf" Foreground="#ECF2FB" FontSize="11" Margin="8,0,0,0"/>
                      <TextBlock Text="Documentos" Foreground="#7B879B" FontSize="9.8" VerticalAlignment="Center" Margin="7,0,0,0"/>
                      <TextBlock Text="Abrir" Foreground="#6EA8FE" FontSize="9.5" Margin="10,0,0,0"/>
                    </StackPanel>
                    <Border Background="#1F6EA8FE" CornerRadius="7" Padding="7,5" Margin="0,2,0,0">
                      <StackPanel Orientation="Horizontal">
                        <TextBlock Text="&#xE8B7;" FontFamily="Segoe MDL2 Assets" Foreground="#AEBBD0" FontSize="11" VerticalAlignment="Center"/>
                        <TextBlock Text="Presupuestos" Foreground="#ECF2FB" FontSize="11" Margin="8,0,0,0"/>
                        <TextBlock Text="Documentos" Foreground="#7B879B" FontSize="9.8" VerticalAlignment="Center" Margin="7,0,0,0"/>
                        <TextBlock Text="Abrir" Foreground="#6EA8FE" FontSize="9.5" Margin="10,0,0,0"/>
                      </StackPanel>
                    </Border>
                  </StackPanel>
                </Border>
                <Border Background="#136EA8FE" BorderBrush="#2C6EA8FE" BorderThickness="1" CornerRadius="11" Padding="11,9" Margin="0,14,0,0">
                  <StackPanel Orientation="Horizontal">
                    <TextBlock Text="&#xE946;" FontFamily="Segoe MDL2 Assets" Foreground="#6EA8FE" FontSize="14" VerticalAlignment="Top" Margin="0,1,8,0"/>
                    <TextBlock Text="Sin comandos ni conocimientos técnicos. Si prefieres no decidir ahora, puedes usar la configuración recomendada y ajustar todo después desde Ajustes." Foreground="#B9C8E6" FontSize="11" TextWrapping="Wrap" Width="530"/>
                  </StackPanel>
                </Border>
              </StackPanel>

              <!-- 1 Carpetas -->
              <StackPanel x:Name="PanelFolders" Visibility="Collapsed">
                <TextBlock Text="PASO 2 DE 5" Foreground="#6EA8FE" FontSize="10" FontWeight="Bold" Margin="0,0,0,6"/>
                <TextBlock Text="¿Dónde quieres buscar?" Foreground="#F4F6FA" FontSize="24" FontWeight="SemiBold"/>
                <TextBlock Text="Elige las carpetas donde suelen estar tus archivos. Spotlite buscará por nombre y ruta, y podrás cambiarlas cuando quieras desde Ajustes." Foreground="#B0BBCD" FontSize="12.5" TextWrapping="Wrap" Margin="0,7,0,16"/>
                <StackPanel x:Name="FolderList"/>
                <TextBlock x:Name="FolderEmptyHint" Text="No hay carpetas seleccionadas. Agrega al menos una carpeta para continuar." Foreground="#F0C674" FontSize="11" TextWrapping="Wrap" Margin="2,0,0,8" Visibility="Collapsed"/>
                <Button x:Name="AddFolderBtn" Style="{StaticResource SecondaryBtn}" Content="+  Agregar otra carpeta..." Margin="0,2,0,0" Height="40"/>
                <Border Background="#136EA8FE" BorderBrush="#2C6EA8FE" BorderThickness="1" CornerRadius="11" Padding="11,9" Margin="0,14,0,0">
                  <StackPanel Orientation="Horizontal">
                    <TextBlock Text="&#xE8B7;" FontFamily="Segoe MDL2 Assets" Foreground="#6EA8FE" FontSize="14" VerticalAlignment="Top" Margin="0,1,8,0"/>
                    <TextBlock Text="Además se añaden automáticamente tus apps del Menú Inicio y accesos directos. Spotlite solo lee nombres y rutas: nunca modifica tus archivos." Foreground="#B9C8E6" FontSize="11" TextWrapping="Wrap" Width="540"/>
                  </StackPanel>
                </Border>
              </StackPanel>

              <!-- 2 Exclusiones -->
              <StackPanel x:Name="PanelExclusions" Visibility="Collapsed">
                <TextBlock Text="PASO 3 DE 5" Foreground="#6EA8FE" FontSize="10" FontWeight="Bold" Margin="0,0,0,6"/>
                <TextBlock Text="¿Qué prefieres dejar fuera?" Foreground="#F4F6FA" FontSize="24" FontWeight="SemiBold"/>
                <TextBlock Text="Menos archivos innecesarios hacen que buscar sea más rápido. Elige un perfil o ajusta a tu gusto: todo se puede cambiar después." Foreground="#B0BBCD" FontSize="12.5" TextWrapping="Wrap" Margin="0,6,0,10"/>
                <RadioButton x:Name="ModeBalanced" GroupName="ExclMode" Style="{StaticResource CardRadio}">
                  <StackPanel>
                    <StackPanel Orientation="Horizontal">
                      <TextBlock Text="Equilibrado" Foreground="#EEF0F4" FontSize="12.5" FontWeight="SemiBold"/>
                      <Border Background="#1A74D69E" BorderBrush="#3374D69E" BorderThickness="1" CornerRadius="9" Margin="8,0,0,0" Padding="7,2">
                        <TextBlock Text="Recomendado" Foreground="#A7E2BF" FontSize="9.5" FontWeight="SemiBold"/>
                      </Border>
                    </StackPanel>
                    <TextBlock Text="Omite carpetas de desarrollo, dependencias y temporales. Ideal para la mayoría de las personas." Foreground="#94A0B3" FontSize="11" TextWrapping="Wrap" Margin="0,4,0,0"/>
                    <TextBlock Text="build · node_modules · temporales · .dll" Foreground="#9AA7BC" FontSize="9.8" Margin="0,6,0,0"/>
                  </StackPanel>
                </RadioButton>
                <RadioButton x:Name="ModeAll" GroupName="ExclMode" Style="{StaticResource CardRadio}">
                  <StackPanel>
                    <TextBlock Text="Incluir todo" Foreground="#EEF0F4" FontSize="12.5" FontWeight="SemiBold"/>
                    <TextBlock Text="Indexa también esas carpetas. Encuentra hasta el último archivo, a cambio de un índice más grande y algo más lento." Foreground="#94A0B3" FontSize="11" TextWrapping="Wrap" Margin="0,4,0,0"/>
                  </StackPanel>
                </RadioButton>
                <RadioButton x:Name="ModeCustom" GroupName="ExclMode" Style="{StaticResource CardRadio}">
                  <StackPanel>
                    <TextBlock Text="Personalizado" Foreground="#EEF0F4" FontSize="12.5" FontWeight="SemiBold"/>
                    <TextBlock Text="Elige exactamente qué omitir y agrega tus propias carpetas o extensiones." Foreground="#94A0B3" FontSize="11" TextWrapping="Wrap" Margin="0,4,0,0"/>
                  </StackPanel>
                </RadioButton>
                <Border x:Name="CustomExclusionsPanel" Visibility="Collapsed" Background="#07FFFFFF" BorderBrush="#12FFFFFF" BorderThickness="1" CornerRadius="12" Padding="10,8" Margin="0,2,0,0">
                  <StackPanel>
                    <CheckBox x:Name="CustomBuild" Style="{StaticResource DarkCheck}" Content="Artefactos de compilación (dist, build, target, __pycache__...)"/>
                    <CheckBox x:Name="CustomDeps" Style="{StaticResource DarkCheck}" Content="Dependencias (node_modules, .venv, vendor, .gradle...)"/>
                    <CheckBox x:Name="CustomTemp" Style="{StaticResource DarkCheck}" Content="Temporales y caches (.tmp, .log, .cache, .bak...)"/>
                    <CheckBox x:Name="CustomBins" Style="{StaticResource DarkCheck}" Content="Binarios de librerías (.dll, .lib, .pdb, .pyc...)"/>
                    <Grid Margin="0,7,0,0">
                      <Grid.ColumnDefinitions>
                        <ColumnDefinition Width="*"/>
                        <ColumnDefinition Width="Auto"/>
                        <ColumnDefinition Width="Auto"/>
                      </Grid.ColumnDefinitions>
                      <TextBox x:Name="ExtraExcludeInput" Style="{StaticResource DarkText}" Height="32" ToolTip="Ej.: .git (carpeta) o .zip (extensión)"/>
                      <StackPanel Grid.Column="1" Orientation="Horizontal" Margin="2,0,0,0">
                        <RadioButton x:Name="ExtraTypeDir" Content="Carpeta" GroupName="ExtraType" IsChecked="True" Style="{StaticResource TypePill}" ToolTip="Excluir una carpeta por nombre"/>
                        <RadioButton x:Name="ExtraTypeExt" Content="Extensión" GroupName="ExtraType" Style="{StaticResource TypePill}" ToolTip="Excluir archivos por extensión"/>
                      </StackPanel>
                      <Button x:Name="AddExtraExcludeBtn" Grid.Column="2" Style="{StaticResource SecondaryBtn}" Content="Agregar" Height="32" Margin="6,0,0,0"/>
                    </Grid>
                    <WrapPanel x:Name="ExtraExcludeList" Margin="0,7,0,0"/>
                  </StackPanel>
                </Border>
                <TextBlock Text="Las carpetas del sistema (Papelera, System Volume Information, etc.) se omiten siempre." Foreground="#7B879B" FontSize="10.2" Margin="0,8,0,0" TextWrapping="Wrap"/>
              </StackPanel>

              <!-- 3 Opciones -->
              <StackPanel x:Name="PanelOptions" Visibility="Collapsed">
                <TextBlock Text="PASO 4 DE 5" Foreground="#6EA8FE" FontSize="10" FontWeight="Bold" Margin="0,0,0,6"/>
                <TextBlock Text="Ubicación y arranque" Foreground="#F4F6FA" FontSize="24" FontWeight="SemiBold"/>
                <TextBlock Text="Estos son los valores recomendados. Solo cambia algo si sabes dónde quieres guardarlo." Foreground="#B0BBCD" FontSize="12.5" TextWrapping="Wrap" Margin="0,7,0,12"/>
                <TextBlock Text="DÓNDE SE INSTALA" Foreground="#94A0B3" FontSize="9.8" FontWeight="Bold" Margin="0,0,0,6"/>
                <Border Background="#09FFFFFF" BorderBrush="#12FFFFFF" BorderThickness="1" CornerRadius="12" Padding="12,3">
                  <StackPanel>
                    <Grid Margin="0,5,0,5">
                      <Grid.ColumnDefinitions><ColumnDefinition Width="34"/><ColumnDefinition Width="*"/><ColumnDefinition Width="Auto"/></Grid.ColumnDefinitions>
                      <Border Grid.Column="0" Width="30" Height="30" CornerRadius="9" Background="#0BFFFFFF"><TextBlock Text="&#xE7F1;" FontFamily="Segoe MDL2 Assets" Foreground="#AEBCD2" FontSize="14" HorizontalAlignment="Center" VerticalAlignment="Center"/></Border>
                      <StackPanel Grid.Column="1" Margin="9,0,0,0">
                        <StackPanel Orientation="Horizontal">
                          <TextBlock Text="Programas" Foreground="#E6EBF4" FontSize="12" FontWeight="SemiBold"/>
                          <Border Background="#1F6EA8FE" CornerRadius="9" Padding="7,1" Margin="6,0,0,0"><TextBlock Text="Solo para ti" Foreground="#B8D2FF" FontSize="9"/></Border>
                        </StackPanel>
                        <TextBlock Text="Archivos de Spotlite. No hacen falta permisos de administrador." Foreground="#7B879B" FontSize="10" Margin="0,1,0,0" TextWrapping="Wrap"/>
                        <TextBlock x:Name="InstallPathText" Foreground="#9AA6B9" FontFamily="Cascadia Mono, Consolas" FontSize="10" Margin="0,2,0,0" TextTrimming="CharacterEllipsis"/>
                      </StackPanel>
                      <Button x:Name="PickInstallBtn" Grid.Column="2" Style="{StaticResource LinkBtn}" Content="Cambiar..." VerticalAlignment="Center"/>
                    </Grid>
                    <Border Height="1" Background="#0FFFFFFF"/>
                    <Grid Margin="0,5,0,5">
                      <Grid.ColumnDefinitions><ColumnDefinition Width="34"/><ColumnDefinition Width="*"/><ColumnDefinition Width="Auto"/></Grid.ColumnDefinitions>
                      <Border Grid.Column="0" Width="30" Height="30" CornerRadius="9" Background="#0BFFFFFF"><TextBlock Text="&#xE8CE;" FontFamily="Segoe MDL2 Assets" Foreground="#AEBCD2" FontSize="14" HorizontalAlignment="Center" VerticalAlignment="Center"/></Border>
                      <StackPanel Grid.Column="1" Margin="9,0,0,0">
                        <StackPanel Orientation="Horizontal">
                          <TextBlock Text="Datos y preferencias" Foreground="#E6EBF4" FontSize="12" FontWeight="SemiBold"/>
                          <Border Background="#1A74D69E" CornerRadius="9" Padding="7,1" Margin="6,0,0,0"><TextBlock Text="Recomendado" Foreground="#A7E2BF" FontSize="9"/></Border>
                        </StackPanel>
                        <TextBlock Text="Índice de búsqueda, ajustes, historial y copias de seguridad." Foreground="#7B879B" FontSize="10" Margin="0,1,0,0" TextWrapping="Wrap"/>
                        <TextBlock x:Name="DataPathText" Foreground="#9AA6B9" FontFamily="Cascadia Mono, Consolas" FontSize="10" Margin="0,2,0,0" TextTrimming="CharacterEllipsis"/>
                      </StackPanel>
                      <Button x:Name="PickDataBtn" Grid.Column="2" Style="{StaticResource LinkBtn}" Content="Cambiar..." VerticalAlignment="Center"/>
                    </Grid>
                  </StackPanel>
                </Border>
                <TextBlock Text="AL TERMINAR" Foreground="#94A0B3" FontSize="9.8" FontWeight="Bold" Margin="0,11,0,4"/>
                <Grid Margin="4,0,4,0">
                  <Grid.ColumnDefinitions><ColumnDefinition Width="*"/><ColumnDefinition Width="Auto"/></Grid.ColumnDefinitions>
                  <Grid.RowDefinitions><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/></Grid.RowDefinitions>
                  <StackPanel Grid.Row="0"><TextBlock Text="Iniciar Spotlite con Windows" Foreground="#E4E9F2" FontSize="12"/><TextBlock Text="Queda listo en la bandeja para abrirlo con Alt + Space." Foreground="#7B879B" FontSize="10" Margin="0,1,0,0"/></StackPanel>
                  <CheckBox x:Name="OptAutostart" Grid.Row="0" Grid.Column="1" Style="{StaticResource Switch}" VerticalAlignment="Center"/>
                  <StackPanel Grid.Row="1" Margin="0,6,0,0"><TextBlock Text="Abrir Spotlite al terminar" Foreground="#E4E9F2" FontSize="12"/><TextBlock Text="Para probarlo ahora mismo." Foreground="#7B879B" FontSize="10" Margin="0,1,0,0"/></StackPanel>
                  <CheckBox x:Name="OptLaunch" Grid.Row="1" Grid.Column="1" Style="{StaticResource Switch}" VerticalAlignment="Center" Margin="0,6,0,0"/>
                  <StackPanel Grid.Row="2" Margin="0,6,0,0"><TextBlock Text="Acceso directo en Inicio" Foreground="#E4E9F2" FontSize="12"/><TextBlock Text="Aparece en el menú Inicio y en la búsqueda de Windows." Foreground="#7B879B" FontSize="10" Margin="0,1,0,0"/></StackPanel>
                  <CheckBox x:Name="OptStartMenu" Grid.Row="2" Grid.Column="1" Style="{StaticResource Switch}" VerticalAlignment="Center" Margin="0,6,0,0"/>
                  <StackPanel Grid.Row="3" Margin="0,6,0,0"><TextBlock Text="Acceso directo en el Escritorio" Foreground="#E4E9F2" FontSize="12"/><TextBlock Text="Opcional." Foreground="#7B879B" FontSize="10" Margin="0,1,0,0"/></StackPanel>
                  <CheckBox x:Name="OptDesktop" Grid.Row="3" Grid.Column="1" Style="{StaticResource Switch}" VerticalAlignment="Center" Margin="0,6,0,0"/>
                </Grid>
                <Border Background="#0EFFCD64" BorderBrush="#26FFCD64" BorderThickness="1" CornerRadius="12" Padding="11,8" Margin="0,10,0,0">
                  <Grid>
                    <Grid.ColumnDefinitions><ColumnDefinition Width="Auto"/><ColumnDefinition Width="*"/><ColumnDefinition Width="Auto"/></Grid.ColumnDefinitions>
                    <Border Width="29" Height="29" CornerRadius="9" Background="#1CFFCD64"><TextBlock Text="&#xE765;" FontFamily="Segoe MDL2 Assets" Foreground="#F1CD7C" FontSize="14" HorizontalAlignment="Center" VerticalAlignment="Center"/></Border>
                    <StackPanel Grid.Column="1" Margin="10,0,0,0">
                      <TextBlock Text="Atajo para abrir Spotlite" Foreground="#F0E5C8" FontSize="11.5" FontWeight="SemiBold"/>
                      <TextBlock Text="Si otra app usa Alt + Space, Spotlite usará Ctrl + Shift + Space automáticamente." Foreground="#A99E83" FontSize="10" TextWrapping="Wrap"/>
                    </StackPanel>
                    <StackPanel Grid.Column="2" Orientation="Horizontal" VerticalAlignment="Center">
                      <Border Background="#14FFFFFF" BorderBrush="#20FFFFFF" BorderThickness="1" CornerRadius="6" Padding="7,5" Margin="0,0,4,0"><TextBlock Text="Alt" Foreground="#F2E8CF" FontSize="10.5"/></Border>
                      <TextBlock Text="+" Foreground="#8E8674" FontSize="10" VerticalAlignment="Center" Margin="0,0,4,0"/>
                      <Border Background="#14FFFFFF" BorderBrush="#20FFFFFF" BorderThickness="1" CornerRadius="6" Padding="7,5"><TextBlock Text="Space" Foreground="#F2E8CF" FontSize="10.5"/></Border>
                    </StackPanel>
                  </Grid>
                </Border>
              </StackPanel>

              <!-- 4 Resumen -->
              <StackPanel x:Name="PanelSummary" Visibility="Collapsed">
                <TextBlock Text="PASO 5 DE 5" Foreground="#6EA8FE" FontSize="10" FontWeight="Bold" Margin="0,0,0,6"/>
                <TextBlock Text="Revisa y confirma" Foreground="#F4F6FA" FontSize="24" FontWeight="SemiBold"/>
                <TextBlock Text="Todo listo. Puedes volver atrás para cambiar cualquier cosa o instalar directamente." Foreground="#B0BBCD" FontSize="12.5" TextWrapping="Wrap" Margin="0,7,0,12"/>
                <Border Background="#09FFFFFF" BorderBrush="#12FFFFFF" BorderThickness="1" CornerRadius="12" Padding="13,2">
                  <StackPanel x:Name="SummaryList"/>
                </Border>
                <Border Background="#136EA8FE" BorderBrush="#2C6EA8FE" BorderThickness="1" CornerRadius="11" Padding="11,8" Margin="0,10,0,0">
                  <StackPanel Orientation="Horizontal">
                    <TextBlock Text="&#xEA18;" FontFamily="Segoe MDL2 Assets" Foreground="#6EA8FE" FontSize="14" VerticalAlignment="Top" Margin="0,1,8,0"/>
                    <TextBlock Text="Instalación para tu usuario, sin permisos de administrador y sin conexión. Si algo falla, el detalle queda en el registro de Spotlite." Foreground="#B9C8E6" FontSize="11" TextWrapping="Wrap" Width="540"/>
                  </StackPanel>
                </Border>
              </StackPanel>

              <!-- 5 Instalando -->
              <StackPanel x:Name="PanelInstalling" Visibility="Collapsed">
                <StackPanel Orientation="Horizontal" Margin="0,22,0,18">
                  <Border Width="42" Height="42" CornerRadius="21" BorderBrush="#206EA8FE" BorderThickness="3">
                    <TextBlock Text="&#xE895;" FontFamily="Segoe MDL2 Assets" Foreground="#6EA8FE" FontSize="16" HorizontalAlignment="Center" VerticalAlignment="Center"/>
                  </Border>
                  <StackPanel Margin="13,0,0,0" Width="500">
                    <TextBlock Text="Instalando Spotlite..." Foreground="#F4F6FA" FontSize="21" FontWeight="SemiBold"/>
                    <TextBlock Text="Esto suele tardar unos segundos. No cierres esta ventana." Foreground="#94A0B3" FontSize="12" Margin="0,4,0,0"/>
                  </StackPanel>
                </StackPanel>
                <Border x:Name="ProgressTrack" Height="8" CornerRadius="4" Background="#13FFFFFF">
                  <Border x:Name="ProgressFill" Height="8" CornerRadius="4" Background="#6EA8FE" HorizontalAlignment="Left" Width="0"/>
                </Border>
                <Grid Margin="0,7,0,0">
                  <TextBlock x:Name="ProgressStage" Text="Preparando instalación..." Foreground="#94A0B3" FontSize="10.5" Margin="0,0,60,0" TextTrimming="CharacterEllipsis"/>
                  <TextBlock x:Name="ProgressPercent" Text="0%" Foreground="#94A0B3" FontSize="10.5" HorizontalAlignment="Right"/>
                </Grid>
                <TextBlock x:Name="ProgressDetail" Text="" Foreground="#7B879B" FontSize="9.8" Margin="0,2,0,0" TextTrimming="CharacterEllipsis"/>
                <StackPanel x:Name="TaskList" Margin="0,22,0,0"/>
                <TextBlock x:Name="InstallErrorText" Foreground="#F0A0A0" FontSize="11.5" TextWrapping="Wrap" Margin="0,16,0,0" Visibility="Collapsed"/>
              </StackPanel>

              <!-- 6 Listo -->
              <StackPanel x:Name="PanelDone" Visibility="Collapsed" HorizontalAlignment="Center" Margin="0,12,0,0">
                <Image x:Name="DoneLogo" Width="64" Height="64" HorizontalAlignment="Center" Margin="0,0,0,14" Stretch="Uniform" Visibility="Collapsed"/>
                <Border x:Name="DoneLogoFallback" Width="64" Height="64" CornerRadius="32" Background="#58B487" HorizontalAlignment="Center" Margin="0,0,0,14">
                  <TextBlock Text="&#xE73E;" FontFamily="Segoe MDL2 Assets" Foreground="#0B1220" FontSize="28" HorizontalAlignment="Center" VerticalAlignment="Center"/>
                </Border>
                <TextBlock Text="INSTALACIÓN COMPLETADA" Foreground="#6EA8FE" FontSize="10" FontWeight="Bold" HorizontalAlignment="Center" Margin="0,0,0,6"/>
                <TextBlock Text="Spotlite está listo" Foreground="#F4F6FA" FontSize="26" FontWeight="SemiBold" HorizontalAlignment="Center"/>
                <TextBlock x:Name="DoneLead" Foreground="#A6AFBF" FontSize="12.5" TextWrapping="Wrap" TextAlignment="Center" Width="460" Margin="0,7,0,0" HorizontalAlignment="Center"/>
                <Border Background="#0FFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" CornerRadius="14" Padding="17,12" HorizontalAlignment="Center" Margin="0,18,0,10">
                  <StackPanel Orientation="Horizontal">
                    <Border Background="#242A36" BorderBrush="#24FFFFFF" BorderThickness="1" CornerRadius="8" Padding="13,7"><TextBlock Text="Alt" Foreground="#F4F6FB" FontSize="18" FontWeight="SemiBold"/></Border>
                    <TextBlock Text="+" Foreground="#7B879B" FontSize="15" VerticalAlignment="Center" Margin="9,0"/>
                    <Border Background="#242A36" BorderBrush="#24FFFFFF" BorderThickness="1" CornerRadius="8" Padding="13,7"><TextBlock Text="Space" Foreground="#F4F6FB" FontSize="18" FontWeight="SemiBold"/></Border>
                  </StackPanel>
                </Border>
                <TextBlock Text="Si otra app usa ese atajo, Spotlite responderá a Ctrl + Shift + Space." Foreground="#94A0B3" FontSize="11" HorizontalAlignment="Center"/>
                <WrapPanel x:Name="DoneChips" HorizontalAlignment="Center" Margin="0,14,0,0"/>
              </StackPanel>
            </Grid>
          </ScrollViewer>

          <!-- Pie -->
          <Border Grid.Row="1" x:Name="Footer" Background="#181B22" BorderBrush="#12FFFFFF" BorderThickness="0,1,0,0" Padding="32,12,30,14">
            <Grid>
              <Button x:Name="BackBtn" Style="{StaticResource GhostBtn}" Content="Atrás" HorizontalAlignment="Left"/>
              <StackPanel Orientation="Horizontal" HorizontalAlignment="Right">
                <Button x:Name="GhostBtn" Style="{StaticResource GhostBtn}" Content="Usar valores recomendados" Margin="0,0,8,0"/>
                <Button x:Name="NextBtn" Style="{StaticResource PrimaryBtn}" Content="Empezar"/>
              </StackPanel>
            </Grid>
          </Border>
        </Grid>
      </Grid>
    </Grid>
  </Border>
</Window>
'@

$reader = New-Object System.Xml.XmlNodeReader ([xml]$xaml)
$script:Window = [Windows.Markup.XamlReader]::Load($reader)
$script:Window.Topmost = $false

function Get-El { param([string]$Name) return $script:Window.FindName($Name) }
(Get-El "VersionBadge").Text = "v$($script:Version)"

function Limit-TextUtf8 {
    param([string]$Text, [int]$Max)
    if ([string]::IsNullOrEmpty($Text) -or $Max -le 0) { return "" }
    $info = New-Object System.Globalization.StringInfo($Text)
    if ($info.LengthInTextElements -le $Max) { return $Text }
    if ($Max -eq 1) { return "…" }
    return $info.SubstringByTextElements(0, $Max - 1) + "…"
}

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
            foreach ($name in @("TitleLogo", "SidebarLogo", "WelcomeLogo", "DoneLogo")) { (Get-El $name).Source = $bmp }
            $hasLogo = $true
        } catch { $hasLogo = $false }
    }
    foreach ($pair in @(
        @("TitleLogo", "TitleLogoFallback"),
        @("SidebarLogo", "SidebarLogoFallback"),
        @("WelcomeLogo", "WelcomeLogoFallback"),
        @("DoneLogo", "DoneLogoFallback")
    )) {
        (Get-El $pair[0]).Visibility = if ($hasLogo) { "Visible" } else { "Collapsed" }
        (Get-El $pair[1]).Visibility = if ($hasLogo) { "Collapsed" } else { "Visible" }
    }
}
Set-BrandLogo

function New-Thickness {
    param([double[]]$Values)
    switch ($Values.Count) {
        1 { return [System.Windows.Thickness]::new($Values[0]) }
        2 { return [System.Windows.Thickness]::new($Values[0], $Values[1], $Values[0], $Values[1]) }
        4 { return [System.Windows.Thickness]::new($Values[0], $Values[1], $Values[2], $Values[3]) }
        default { return [System.Windows.Thickness]::new(0) }
    }
}

function Update-Steps {
    $panel = Get-El "StepsPanel"
    $panel.Children.Clear()
    $labels = @("Bienvenida", "Carpetas", "Qué omitir", "Opciones", "Instalar")
    for ($i = 0; $i -lt 5; $i++) {
        $done = ($script:Step -gt $i) -or ($script:Step -eq 6)
        $active = (-not $done) -and ($i -eq [Math]::Min($script:Step, 4))
        $row = New-Object System.Windows.Controls.Border
        $row.CornerRadius = New-Object System.Windows.CornerRadius 9
        $row.Padding = New-Thickness 9,8
        $row.Margin = New-Thickness 0,0,0,3
        if ($active) {
            $row.Background = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#296EA8FE"))
            $row.BorderBrush = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#6EA8FE"))
            $row.BorderThickness = New-Thickness 2,0,0,0
        }
        $grid = New-Object System.Windows.Controls.StackPanel
        $grid.Orientation = "Horizontal"
        $circle = New-Object System.Windows.Controls.Border
        $circle.Width = 21; $circle.Height = 21
        $circle.CornerRadius = New-Object System.Windows.CornerRadius 10.5
        $circle.Margin = New-Thickness 0,0,10,0
        if ($done -or $active) {
            $circle.Background = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString($(if ($done) { "#2E6EA8FE" } else { "#336EA8FE" })))
            $circle.BorderBrush = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#6EA8FE"))
        } else {
            $circle.Background = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#08FFFFFF"))
            $circle.BorderBrush = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#26FFFFFF"))
        }
        $circle.BorderThickness = New-Thickness 1
        $num = New-Object System.Windows.Controls.TextBlock
        if ($done) {
            $num.Text = [char]0xE73E
            $num.FontFamily = New-Object System.Windows.Media.FontFamily "Segoe MDL2 Assets"
            $num.FontSize = 10
        } else {
            $num.Text = [string]($i + 1)
            $num.FontSize = 10
            $num.FontWeight = "SemiBold"
        }
        $num.HorizontalAlignment = "Center"; $num.VerticalAlignment = "Center"
        $num.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString($(if ($done -or $active) { "#CFE1FF" } else { "#8C96A8" })))
        $circle.Child = $num
        $label = New-Object System.Windows.Controls.TextBlock
        $label.Text = $labels[$i]
        $label.FontSize = 12
        if ($active) { $label.FontWeight = "SemiBold" } else { $label.FontWeight = "Normal" }
        $label.VerticalAlignment = "Center"
        $label.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString($(if ($active) { "#F0F5FF" } elseif ($done) { "#A0ADC0" } else { "#929DB0" })))
        [void]$grid.Children.Add($circle); [void]$grid.Children.Add($label)
        $row.Child = $grid
        [void]$panel.Children.Add($row)
    }
}

function Set-Step {
    param([int]$Next)
    $script:Step = $Next
    $script:InstallFailed = $false
    $names = @("PanelWelcome", "PanelFolders", "PanelExclusions", "PanelOptions", "PanelSummary", "PanelInstalling", "PanelDone")
    for ($i = 0; $i -lt $names.Count; $i++) {
        (Get-El $names[$i]).Visibility = if ($i -eq $Next) { "Visible" } else { "Collapsed" }
    }
    if ($Next -eq 4) { Render-Summary }
    if ($Next -eq 6) { Render-Done }
    Update-Steps
    Update-Footer
    (Get-El "ContentScroll").ScrollToTop()
}

function Update-Footer {
    $footer = Get-El "Footer"
    $back = Get-El "BackBtn"
    $ghost = Get-El "GhostBtn"
    $next = Get-El "NextBtn"
    if ($script:Step -eq 5) { $footer.Visibility = "Collapsed"; return }
    $footer.Visibility = "Visible"
    $back.Visibility = "Visible"
    $back.Style = $script:Window.Resources["GhostBtn"]
    $ghost.Visibility = "Collapsed"
    $next.IsEnabled = $true
    switch ($script:Step) {
        0 { $back.Visibility = "Collapsed"; $ghost.Visibility = "Visible"; $ghost.Content = "Usar valores recomendados"; $next.Content = "Empezar" }
        4 { $back.Content = "Atrás"; $next.Content = "Instalar Spotlite" }
        6 { $back.Style = $script:Window.Resources["SecondaryBtn"]; $back.Content = "Finalizar"; $next.Content = "Abrir Spotlite" }
        default { $back.Content = "Atrás"; $next.Content = "Continuar" }
    }
}

function Get-FolderName {
    param([string]$Path)
    $clean = $Path.TrimEnd([char]'\', [char]'/')
    $leaf = Split-Path -Leaf $clean
    if ([string]::IsNullOrWhiteSpace($leaf)) { return $clean }
    return $leaf
}

function Render-Folders {
    $list = Get-El "FolderList"
    $list.Children.Clear()
    for ($i = 0; $i -lt $script:State.Folders.Count; $i++) {
        $folder = $script:State.Folders[$i]
        $row = New-Object System.Windows.Controls.Border
        $row.Background = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#09FFFFFF"))
        $row.BorderBrush = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#14FFFFFF"))
        $row.BorderThickness = New-Thickness 1
        $row.CornerRadius = New-Object System.Windows.CornerRadius 12
        $row.Padding = New-Thickness 12,10
        $row.Margin = New-Thickness 0,0,0,7
        $grid = New-Object System.Windows.Controls.Grid
        $grid.ColumnDefinitions.Add((New-Object System.Windows.Controls.ColumnDefinition))
        $grid.ColumnDefinitions[0].Width = "Auto"
        $grid.ColumnDefinitions.Add((New-Object System.Windows.Controls.ColumnDefinition))
        $grid.ColumnDefinitions[1].Width = "*"
        $grid.ColumnDefinitions.Add((New-Object System.Windows.Controls.ColumnDefinition))
        $grid.ColumnDefinitions[2].Width = "Auto"
        $icon = New-Object System.Windows.Controls.Border
        $icon.Width = 34; $icon.Height = 34; $icon.CornerRadius = New-Object System.Windows.CornerRadius 10
        $icon.Background = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#1AFFCD64"))
        $icon.HorizontalAlignment = "Left"; $icon.VerticalAlignment = "Center"
        $glyph = New-Object System.Windows.Controls.TextBlock
        $glyph.Text = [char]0xE8B7
        $glyph.FontFamily = New-Object System.Windows.Media.FontFamily "Segoe MDL2 Assets"
        $glyph.FontSize = 16; $glyph.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#F3CF7F"))
        $glyph.HorizontalAlignment = "Center"; $glyph.VerticalAlignment = "Center"
        $icon.Child = $glyph
        [void]$grid.Children.Add($icon)
        $info = New-Object System.Windows.Controls.StackPanel
        $info.Margin = New-Thickness 10,0,8,0
        $info.VerticalAlignment = "Center"
        $titleLine = New-Object System.Windows.Controls.StackPanel
        $titleLine.Orientation = "Horizontal"
        $name = New-Object System.Windows.Controls.TextBlock
        $name.Text = $folder.Name; $name.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#E9EDF5"))
        $name.FontSize = 12.5; $name.FontWeight = "SemiBold"
        [void]$titleLine.Children.Add($name)
        if ($folder.Recommended) {
            $badge = New-Object System.Windows.Controls.Border
            $badge.Background = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#1A74D69E"))
            $badge.CornerRadius = New-Object System.Windows.CornerRadius 9
            $badge.Padding = New-Thickness 7,1
            $badge.Margin = New-Thickness 7,0,0,0
            $bt = New-Object System.Windows.Controls.TextBlock
            $bt.Text = "Recomendada"; $bt.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#A7E2BF")); $bt.FontSize = 9.5
            $badge.Child = $bt
            [void]$titleLine.Children.Add($badge)
        }
        $path = New-Object System.Windows.Controls.TextBlock
        $path.Text = $folder.Path; $path.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#7B879B"))
        $path.FontFamily = New-Object System.Windows.Media.FontFamily "Cascadia Mono, Consolas"; $path.FontSize = 10; $path.TextTrimming = "CharacterEllipsis"; $path.Margin = New-Thickness 0,2,0,0
        [void]$info.Children.Add($titleLine); [void]$info.Children.Add($path)
        [System.Windows.Controls.Grid]::SetColumn($info, 1)
        [void]$grid.Children.Add($info)
        $remove = New-Object System.Windows.Controls.Button
        $remove.Content = "Quitar"
        $remove.Style = $script:Window.Resources["LinkBtn"]
        $remove.Tag = [string]$i
        $remove.IsEnabled = ($script:State.Folders.Count -gt 1)
        $remove.VerticalAlignment = "Center"
        $remove.Add_Click({ param($sender, $e) Remove-Folder ($sender.Tag) })
        [System.Windows.Controls.Grid]::SetColumn($remove, 2)
        [void]$grid.Children.Add($remove)
        $row.Child = $grid
        [void]$list.Children.Add($row)
    }
    $hint = Get-El "FolderEmptyHint"
    if ($hint) {
        $hint.Visibility = if ($script:State.Folders.Count -eq 0) { "Visible" } else { "Collapsed" }
    }
}

function Remove-Folder {
    param([string]$Index)
    if ($script:State.Folders.Count -le 1) { return }
    $script:State.Folders.RemoveAt([int]$Index)
    Render-Folders
}

function Show-FolderPicker {
    param([string]$InitialPath)
    $dlg = New-Object System.Windows.Forms.FolderBrowserDialog
    $dlg.Description = "Seleccionar carpeta"
    $dlg.ShowNewFolderButton = $true
    if ($InitialPath -and (Test-Path -LiteralPath $InitialPath -PathType Container)) { $dlg.SelectedPath = $InitialPath }
    $helper = New-Object System.Windows.Interop.WindowInteropHelper($script:Window)
    $owner = New-Object System.Windows.Forms.NativeWindow
    $owner.AssignHandle($helper.Handle)
    try { $result = $dlg.ShowDialog($owner) } finally { $owner.ReleaseHandle() }
    if ($result -eq [System.Windows.Forms.DialogResult]::OK) { return $dlg.SelectedPath }
    return $null
}

function Update-Paths {
    (Get-El "InstallPathText").Text = $script:State.InstallDir
    (Get-El "DataPathText").Text = $script:State.DataDir
}

function Sync-OptionsUI {
    (Get-El "OptAutostart").IsChecked = [bool]$script:State.Options.autostart
    (Get-El "OptLaunch").IsChecked = [bool]$script:State.Options.launch
    (Get-El "OptStartMenu").IsChecked = [bool]$script:State.Options.startMenu
    (Get-El "OptDesktop").IsChecked = [bool]$script:State.Options.desktop
}

function Get-ExtraTypeChoice {
    $ext = Get-El "ExtraTypeExt"
    if ($ext -and $ext.IsChecked) { return "ext" }
    return "dir"
}

function Set-ExtraTypeChoice {
    param([string]$Type)
    if ($Type -eq "ext") {
        (Get-El "ExtraTypeDir").IsChecked = $false
        (Get-El "ExtraTypeExt").IsChecked = $true
    } else {
        (Get-El "ExtraTypeExt").IsChecked = $false
        (Get-El "ExtraTypeDir").IsChecked = $true
    }
}

function Get-AutoExtraType {
    param([string]$Value)
    $v = $Value.Trim()
    $lower = $v.ToLowerInvariant()
    if ($script:KnownHiddenDirs -contains $lower) { return "dir" }
    if ($v.EndsWith("/") -or $v.EndsWith([string][char]92)) { return "dir" }
    if ($v.StartsWith(".")) { return "ext" }
    return $null
}

function Normalize-ExtraValue {
    param([string]$Type, [string]$Value)
    $v = $Value.Trim()
    if ($Type -eq "ext") {
        if (-not $v.StartsWith(".")) { $v = "." + $v }
    } else {
        $v = $v.TrimEnd([char]'/', [char]92)
    }
    return $v
}

function Add-ExtraToState {
    param([string]$Type, [string]$Value)
    $v = Normalize-ExtraValue -Type $Type -Value $Value
    if ([string]::IsNullOrWhiteSpace($v) -or $v -eq ".") { return }
    if ($v.Length -gt 256) { return }
    if (@($v.ToCharArray() | Where-Object { [int]$_ -lt 32 -or [int]$_ -eq 127 }).Count -gt 0) { return }
    if ($Type -eq "ext") { $list = $script:State.ExtraSuffixes } else { $list = $script:State.ExtraDirs }
    foreach ($existing in $list) {
        if ([string]$existing -ieq $v) { return }
    }
    [void]$list.Add($v)
}

function Classify-LegacyExtra {
    param([string]$Raw)
    $value = $Raw.Trim()
    if (-not $value) { return $null }
    $lower = $value.ToLowerInvariant()
    if ($lower.StartsWith("dir:")) {
        return @{ Type = "dir"; Value = (Normalize-ExtraValue "dir" $value.Substring(4)) }
    }
    if ($lower.StartsWith("ext:")) {
        return @{ Type = "ext"; Value = (Normalize-ExtraValue "ext" $value.Substring(4)) }
    }
    if ($value.EndsWith("/") -or $value.EndsWith([string][char]92)) {
        return @{ Type = "dir"; Value = (Normalize-ExtraValue "dir" $value) }
    }
    if ($script:KnownHiddenDirs -contains $lower) {
        return @{ Type = "dir"; Value = (Normalize-ExtraValue "dir" $value) }
    }
    if ($value.StartsWith(".")) {
        return @{ Type = "ext"; Value = (Normalize-ExtraValue "ext" $value) }
    }
    return @{ Type = "dir"; Value = (Normalize-ExtraValue "dir" $value) }
}

function Sync-ExclusionsUI {
    $balanced = Get-El "ModeBalanced"; $all = Get-El "ModeAll"; $custom = Get-El "ModeCustom"
    $balanced.IsChecked = ($script:State.ExclusionsMode -eq "balanced")
    $all.IsChecked = ($script:State.ExclusionsMode -eq "all")
    $custom.IsChecked = ($script:State.ExclusionsMode -eq "custom")
    (Get-El "CustomExclusionsPanel").Visibility = if ($script:State.ExclusionsMode -eq "custom") { "Visible" } else { "Collapsed" }
    (Get-El "CustomBuild").IsChecked = [bool]$script:State.Custom.build
    (Get-El "CustomDeps").IsChecked = [bool]$script:State.Custom.deps
    (Get-El "CustomTemp").IsChecked = [bool]$script:State.Custom.temp
    (Get-El "CustomBins").IsChecked = [bool]$script:State.Custom.bins
    $wrap = Get-El "ExtraExcludeList"; $wrap.Children.Clear()
    $entries = New-Object System.Collections.ArrayList
    $i = 0
    foreach ($item in $script:State.ExtraDirs) {
        [void]$entries.Add(@{ Type = "dir"; Label = "Carpeta"; Value = [string]$item; Index = $i })
        $i++
    }
    $i = 0
    foreach ($item in $script:State.ExtraSuffixes) {
        [void]$entries.Add(@{ Type = "ext"; Label = "Extensión"; Value = [string]$item; Index = $i })
        $i++
    }
    foreach ($entry in $entries) {
        $border = New-Object System.Windows.Controls.Border
        $border.Background = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#0DFFFFFF"))
        $border.BorderBrush = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#14FFFFFF"))
        $border.BorderThickness = New-Thickness 1
        $border.CornerRadius = New-Object System.Windows.CornerRadius 5
        $border.Padding = New-Thickness 6,2,2,2
        $border.Margin = New-Thickness 0,0,4,4
        $sp = New-Object System.Windows.Controls.StackPanel; $sp.Orientation = "Horizontal"
        $t = New-Object System.Windows.Controls.TextBlock
        $t.Text = "$($entry.Label): $($entry.Value)"
        $t.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#B7C6DA"))
        $t.FontSize = 9.5
        $t.VerticalAlignment = "Center"
        [void]$sp.Children.Add($t)
        $remove = New-Object System.Windows.Controls.Button
        $remove.Content = [string][char]0x00D7
        $remove.Style = $script:Window.Resources["LinkBtn"]
        $remove.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#DCE6F5"))
        $remove.FontSize = 12
        $remove.FontWeight = "Bold"
        $remove.Padding = New-Thickness 6,1
        $remove.Margin = New-Thickness 4,0,0,0
        $remove.Tag = "$($entry.Type)|$($entry.Index)"
        $remove.ToolTip = "Quitar"
        $remove.VerticalAlignment = "Center"
        $remove.Add_Click({ param($sender, $e) Remove-ExtraItem ([string]$sender.Tag) })
        [void]$sp.Children.Add($remove)
        $border.Child = $sp
        [void]$wrap.Children.Add($border)
    }
}

function Remove-ExtraItem {
    param([string]$Tag)
    $parts = $Tag.Split("|")
    if ($parts.Count -ne 2) { return }
    $index = 0
    if (-not [int]::TryParse($parts[1], [ref]$index)) { return }
    if ($parts[0] -eq "ext") { $list = $script:State.ExtraSuffixes } else { $list = $script:State.ExtraDirs }
    if ($index -ge 0 -and $index -lt $list.Count) {
        $list.RemoveAt($index)
    }
    Sync-ExclusionsUI
}

function Add-ExtraExclude {
    $input = Get-El "ExtraExcludeInput"
    $value = $input.Text.Trim()
    if (-not $value) { return }
    Add-ExtraToState -Type (Get-ExtraTypeChoice) -Value $value
    $input.Text = ""
    Sync-ExclusionsUI
}

function Get-ExclusionSummary {
    if ($script:State.ExclusionsMode -eq "all") { return @("Incluir todo", "Se indexa todo el contenido de las carpetas elegidas.") }
    if ($script:State.ExclusionsMode -eq "custom") {
        $names = @()
        foreach ($key in @("build", "deps", "temp", "bins")) {
            if ($script:State.Custom[$key]) { $names += $key }
        }
        $detail = if ($names.Count -gt 0) { "Omite: " + ($names -join ", ") } else { "Sin categorías omitidas" }
        $extraParts = @()
        if ($script:State.ExtraDirs.Count -gt 0) { $extraParts += "carpetas: " + (@($script:State.ExtraDirs) -join ", ") }
        if ($script:State.ExtraSuffixes.Count -gt 0) { $extraParts += "extensiones: " + (@($script:State.ExtraSuffixes) -join ", ") }
        if ($extraParts.Count -gt 0) { $detail += " · extras: " + ($extraParts -join "; ") }
        return @("Personalizado", $detail)
    }
    return @("Equilibrado", "Omite compilación, dependencias, temporales y binarios de librerías.")
}

function Render-Summary {
    $list = Get-El "SummaryList"; $list.Children.Clear()
    $folderNames = @($script:State.Folders | ForEach-Object { $_.Name })
    $excl = Get-ExclusionSummary
    $shortcuts = @()
    if ($script:State.Options.startMenu) { $shortcuts += "Inicio" }
    if ($script:State.Options.desktop) { $shortcuts += "Escritorio" }
    $folderCount = $folderNames.Count
    $folderSub = if ($folderCount -eq 1) { "1 carpeta + apps del sistema" } else { "$folderCount carpetas + apps del sistema" }
    $rows = @(
        @{ Label = "Se instalará en"; Value = $script:State.InstallDir; Sub = "Solo para tu usuario · sin permisos de administrador"; Step = 3 },
        @{ Label = "Datos y preferencias"; Value = $script:State.DataDir; Sub = "Índice, ajustes e historial"; Step = 3 },
        @{ Label = "Carpetas a indexar"; Value = ($folderNames -join ", "); Sub = $folderSub; Step = 1 },
        @{ Label = "Qué omitir"; Value = $excl[0]; Sub = $excl[1]; Step = 2 },
        @{ Label = "Inicio automático"; Value = $(if ($script:State.Options.autostart) { "Sí, al iniciar sesión" } else { "No, solo cuando lo abras" }); Sub = $(if ($script:State.Options.autostart) { "Se queda en la bandeja lista para Alt + Space." } else { "" }); Step = 3 },
        @{ Label = "Accesos directos"; Value = $(if ($shortcuts.Count -gt 0) { $shortcuts -join " y " } else { "Ninguno" }); Sub = $(if ($script:State.Options.launch) { "Spotlite se abrirá al terminar la instalación." } else { "" }); Step = 3 }
    )
    for ($i = 0; $i -lt $rows.Count; $i++) {
        $r = $rows[$i]
        $row = New-Object System.Windows.Controls.Grid
        $row.Margin = New-Thickness 0,5,0,5
        $row.ColumnDefinitions.Add((New-Object System.Windows.Controls.ColumnDefinition))
        $row.ColumnDefinitions[0].Width = "*"
        $row.ColumnDefinitions.Add((New-Object System.Windows.Controls.ColumnDefinition))
        $row.ColumnDefinitions[1].Width = "Auto"
        $sp = New-Object System.Windows.Controls.StackPanel
        $l = New-Object System.Windows.Controls.TextBlock; $l.Text = $r.Label.ToUpperInvariant(); $l.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#7B879B")); $l.FontSize = 9.5; $l.FontWeight = "SemiBold"
        $v = New-Object System.Windows.Controls.TextBlock; $v.Text = $r.Value; $v.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#E5EAF3")); $v.FontSize = 11.8; $v.TextWrapping = "Wrap"; $v.Margin = New-Thickness 0,2,0,0
        [void]$sp.Children.Add($l); [void]$sp.Children.Add($v)
        if ($r.Sub) {
            $s = New-Object System.Windows.Controls.TextBlock; $s.Text = $r.Sub; $s.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#7B879B")); $s.FontSize = 10; $s.TextWrapping = "Wrap"; $s.Margin = New-Thickness 0,2,0,0
            [void]$sp.Children.Add($s)
        }
        [void]$row.Children.Add($sp)
        $change = New-Object System.Windows.Controls.Button; $change.Content = "Cambiar"; $change.Style = $script:Window.Resources["LinkBtn"]; $change.Tag = [string]$r.Step; $change.VerticalAlignment = "Top"
        $change.Add_Click({ param($sender, $e) Set-Step ([int]$sender.Tag) })
        [System.Windows.Controls.Grid]::SetColumn($change, 1)
        [void]$row.Children.Add($change)
        [void]$list.Children.Add($row)
        if ($i -lt $rows.Count - 1) {
            $sep = New-Object System.Windows.Controls.Border; $sep.Height = 1; $sep.Background = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#0FFFFFFF"))
            [void]$list.Children.Add($sep)
        }
    }
}

function Render-Done {
    $names = @($script:State.Folders | ForEach-Object { $_.Name })
    if ($names.Count -eq 0) {
        $text = "tus carpetas"
    } elseif ($names.Count -eq 1) {
        $text = $names[0]
    } else {
        $text = (@($names[0..($names.Count - 2)]) -join ", ") + " y " + $names[$names.Count - 1]
    }
    (Get-El "DoneLead").Text = "Ya puedes encontrar tus archivos de $text desde cualquier lugar. Presiona este atajo para abrir Spotlite:"
    $chips = Get-El "DoneChips"; $chips.Children.Clear()
    $excl = Get-ExclusionSummary
    $chipFolder = if ($names.Count -eq 1) { "1 carpeta" } else { "$($names.Count) carpetas" }
    $chipData = @($chipFolder, "Búsqueda: $($excl[0])", $(if ($script:State.Options.autostart) { "Inicio automático" } else { "Inicio manual" }))
    foreach ($item in $chipData) {
        $border = New-Object System.Windows.Controls.Border
        $border.Background = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#0DFFFFFF"))
        $border.BorderBrush = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#16FFFFFF"))
        $border.BorderThickness = New-Thickness 1
        $border.CornerRadius = New-Object System.Windows.CornerRadius 10
        $border.Padding = New-Thickness 9,3
        $border.Margin = New-Thickness 0,0,5,4
        $tb = New-Object System.Windows.Controls.TextBlock; $tb.Text = $item; $tb.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#B7C6DA")); $tb.FontSize = 10
        $border.Child = $tb
        [void]$chips.Children.Add($border)
    }
}

function Render {
    Render-Folders
    Update-Paths
    Sync-ExclusionsUI
    Sync-OptionsUI
    Render-Summary
    Render-Done
    Set-Step $script:Step
}

function Read-SharedBytes {
    param([string]$Path)
    if ([string]::IsNullOrWhiteSpace($Path) -or -not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $null }
    try {
        $fs = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
        try {
            $ms = New-Object IO.MemoryStream
            try {
                $fs.CopyTo($ms)
                return $ms.ToArray()
            } finally { $ms.Dispose() }
        } finally {
            $fs.Dispose()
        }
    } catch {
        return $null
    }
}

function Decode-SharedBytes {
    param([byte[]]$Bytes, [switch]$StageLog)
    if ($null -eq $Bytes -or $Bytes.Length -eq 0) { return "" }
    $strict = New-Object System.Text.UTF8Encoding($false, $true)
    try {
        return ($strict.GetString($Bytes)).TrimStart([char]0xFEFF)
    } catch {
        if ($StageLog) {
            for ($trim = 1; $trim -le 3; $trim++) {
                if ($Bytes.Length -gt $trim) {
                    try {
                        return ($strict.GetString($Bytes, 0, $Bytes.Length - $trim)).TrimStart([char]0xFEFF)
                    } catch { }
                }
            }
            return ""
        }
        try {
            $oem = [System.Text.Encoding]::GetEncoding([System.Globalization.CultureInfo]::CurrentCulture.TextInfo.OEMCodePage)
            return $oem.GetString($Bytes)
        } catch {
            return ""
        }
    }
}

function Read-TextShared {
    param([string]$Path, [switch]$StageLog)
    $bytes = Read-SharedBytes $Path
    if ($null -eq $bytes -or $bytes.Length -eq 0) { return @() }
    $text = Decode-SharedBytes -Bytes $bytes -StageLog:$StageLog
    if ([string]::IsNullOrEmpty($text)) { return @() }
    return @($text -split "`r?`n")
}

function Read-StageLines {
    $stageLines = @(Read-TextShared -Path $script:TempStageLog -StageLog)
    if ($stageLines.Count -gt 0) { return $stageLines }
    return @(Read-TextShared -Path $script:TaskListOutLog)
}

function Set-ProgressWidth {
    param([double]$Percent)
    $track = Get-El "ProgressTrack"
    $fill = Get-El "ProgressFill"
    if ($null -eq $track -or $null -eq $fill) { return }
    $width = $track.ActualWidth
    if ($width -le 0) { $width = 560 }
    $fill.Width = [Math]::Max(0, [Math]::Min($width, $width * $Percent / 100.0))
}

function Update-TaskCards {
    param([int]$ActiveCard)
    $tasks = Get-El "TaskList"
    for ($i = 0; $i -lt $tasks.Children.Count; $i++) {
        $child = $tasks.Children[$i]
        $child.Opacity = if ($ActiveCard -ge 0 -and $i -le $ActiveCard) { 1 } else { 0.45 }
    }
}

function Get-StageProgress {
    param([string]$Stage)
    $s = $Stage.ToLowerInvariant()
    if ($s -match 'deteniendo|cerrando instancia activa') { return @{ Pct = 8; Card = 0 } }
    if ($s -match 'copiando') { return @{ Pct = 20; Card = 0 } }
    if ($s -match 'guardando datos|guardando preferencias|preferencias') { return @{ Pct = 30; Card = 1 } }
    if ($s -match 'indexando apps|apps de windows') { return @{ Pct = 78; Card = 1 } }
    if ($s -match '^indexando .*carpetas? · .*archivos?\)') {
        $pct = 35
        if ($Stage -match '\((\d+) carpetas? · (\d+) archivos?\)') {
            $dirs = [int]$Matches[1]
            $entries = [int]$Matches[2]
            $pct = 35 + [Math]::Min(41, [Math]::Floor($dirs * 1.5) + [Math]::Floor($entries / 20))
        }
        if ($pct -gt 76) { $pct = 76 }
        return @{ Pct = [int]$pct; Card = 1 }
    }
    if ($s -match 'guardando índice|guardando indice') { return @{ Pct = 84; Card = 1 } }
    if ($s -match 'índice listo|indice listo|indexado omitido') { return @{ Pct = 86; Card = 1 } }
    if ($s -match 'registrando inicio|inicio automático omitido|inicio automatico omitido') { return @{ Pct = 88; Card = 2 } }
    if ($s -match 'creando acceso') { return @{ Pct = 90; Card = 3 } }
    if ($s -match 'abriendo spotlite') { return @{ Pct = 94; Card = 3 } }
    if ($s -match 'instalación completada|instalacion completada') { return @{ Pct = 100; Card = 3 } }
    if ($s -match 'creando el índice|creando el indice') { return @{ Pct = 35; Card = 1 } }
    return $null
}

function Set-ProgressStageDisplay {
    param([string]$StageText)
    $main = $StageText
    $detail = ""
    if ($StageText -match '^(Indexando .+?)…\s*\((\d+) carpetas · (\d+) archivos\)$') {
        $folder = $Matches[1]
        $dirs = $Matches[2]
        $entries = $Matches[3]
        $main = (Limit-TextUtf8 -Text $folder -Max 54) + "…"
        $detail = "$dirs carpetas · $entries archivos"
    }
    (Get-El "ProgressStage").Text = $main
    (Get-El "ProgressDetail").Text = $detail
}

function Apply-StageLines {
    param([string[]]$Lines)
    $stageLines = @()
    foreach ($line in @($Lines)) {
        if ($line -match '^\s*\[STAGE\]\s*(.+?)\s*$') { $stageLines += $Matches[1] }
    }
    if ($stageLines.Count -eq 0) { return }
    foreach ($latest in $stageLines) {
        if ($latest -eq $script:LastStage) { continue }
        $script:LastStage = $latest
        Set-ProgressStageDisplay -StageText $latest
        $mapped = Get-StageProgress $latest
        if ($null -ne $mapped) {
            $pct = [int]$mapped.Pct
            if ($pct -lt $script:CurrentPct) { $pct = $script:CurrentPct }
            $script:CurrentPct = $pct
            $script:ProgressCard = [int]$mapped.Card
            (Get-El "ProgressPercent").Text = "$($script:CurrentPct)%"
            Set-ProgressWidth $script:CurrentPct
            Update-TaskCards $script:ProgressCard
        }
    }
}

function Get-InstallFailureDetail {
    param([int]$ExitCode, [string]$ErrPath, [string]$OutPath)
    $errLines = @(Read-TextShared $ErrPath | Where-Object { $_ -and $_.Trim() })
    $outLines = @(Read-TextShared $OutPath | Where-Object { $_ -and $_.Trim() -and ($_ -notmatch '^\s*\[STAGE\]') })
    $errText = ($errLines -join "`n").Trim()
    $outTail = (@($outLines | Select-Object -Last 8) -join "`n").Trim()
    $parts = @()
    if ($errText) { $parts += $errText }
    if ($outTail) {
        if (-not $errText) {
            $parts += $outTail
        } elseif ($errText -notlike "*$outTail*") {
            $parts += $outTail
        }
    }
    if ($parts.Count -eq 0) { return "código de salida $ExitCode (sin detalle)." }
    $detail = $parts -join "`n"
    if ($detail.Length -gt 1500) { $detail = $detail.Substring(0, 1500) + "..." }
    return $detail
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

function Finish-InstallSuccess {
    if ($script:InstallTimer) { $script:InstallTimer.Stop() }
    $script:CurrentPct = 100
    Set-ProgressWidth 100
    (Get-El "ProgressPercent").Text = "100%"
    (Get-El "ProgressStage").Text = "Instalación completada."
    Update-TaskCards 3
    foreach ($child in @((Get-El "TaskList").Children)) {
        if ($child -is [System.Windows.Controls.Border]) { $child.Opacity = 1 }
    }
    Start-Sleep -Milliseconds 250
    Set-Step 6
    foreach ($f in $script:TempFiles) { if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue } }
    if ($script:SmokeInstallConfig) { $script:Window.Close() }
}

function Finish-InstallFailure {
    param([string]$Message)
    if ($script:InstallTimer) { $script:InstallTimer.Stop() }
    $script:InstallFailed = $true
    $err = Get-El "InstallErrorText"
    $err.Text = "No se pudo completar la instalación: $Message"
    $err.Visibility = "Visible"
    (Get-El "ProgressStage").Text = "Instalación detenida."
    $footer = Get-El "Footer"; $footer.Visibility = "Visible"
    $back = Get-El "BackBtn"; $back.Content = "Volver al resumen"; $back.Style = $script:Window.Resources["SecondaryBtn"]; $back.Visibility = "Visible"
    $ghost = Get-El "GhostBtn"; $ghost.Visibility = "Collapsed"
    $next = Get-El "NextBtn"; $next.Content = "Reintentar"; $next.Visibility = "Visible"
    if ($script:SmokeInstallConfig) { $script:Window.Close() }
}

function Update-InstallProgress {
    $proc = $script:InstallProc
    if ($null -eq $proc) { return }
    Apply-StageLines @(Read-StageLines)
    if ($proc.HasExited) {
        if ($script:InstallTimer) { $script:InstallTimer.Stop() }
        try { $proc.WaitForExit() } catch { }
        try { $proc.Refresh() } catch { }
        Apply-StageLines @(Read-StageLines)
        $exitCode = $proc.ExitCode
        if ($null -eq $exitCode) { $exitCode = 1 }
        if ([int]$exitCode -eq 0) {
            Finish-InstallSuccess
        } else {
            $detail = Get-InstallFailureDetail -ExitCode ([int]$exitCode) -ErrPath $script:TaskListErrLog -OutPath $script:TaskListOutLog
            Finish-InstallFailure $detail
        }
    }
}

function Start-Installation {
    if ($script:InstallTimer) { $script:InstallTimer.Stop() }
    Stop-InstallProcess
    $script:InstallFailed = $false
    $script:LastStage = ""
    $script:CurrentPct = 0
    $script:ProgressCard = -1
    (Get-El "InstallErrorText").Visibility = "Collapsed"
    $script:TempConfig = Join-Path ([IO.Path]::GetTempPath()) ("spotlite-setup-" + [guid]::NewGuid().ToString("N") + ".json")
    $script:TaskListOutLog = Join-Path ([IO.Path]::GetTempPath()) ("spotlite-setup-" + [guid]::NewGuid().ToString("N") + ".out.log")
    $script:TaskListErrLog = Join-Path ([IO.Path]::GetTempPath()) ("spotlite-setup-" + [guid]::NewGuid().ToString("N") + ".err.log")
    $script:TempStageLog = Join-Path ([IO.Path]::GetTempPath()) ("spotlite-setup-" + [guid]::NewGuid().ToString("N") + ".stage.log")
    $script:TempFiles.Add($script:TempConfig)
    $script:TempFiles.Add($script:TaskListOutLog)
    $script:TempFiles.Add($script:TaskListErrLog)
    $script:TempFiles.Add($script:TempStageLog)
    $config = [ordered]@{
        roots = @($script:State.Folders | ForEach-Object { $_.Path })
        installDir = $script:State.InstallDir
        dataDir = $script:State.DataDir
        exclusions = [ordered]@{
            mode = $script:State.ExclusionsMode
            custom = [ordered]@{
                build = [bool]$script:State.Custom.build
                deps = [bool]$script:State.Custom.deps
                temp = [bool]$script:State.Custom.temp
                bins = [bool]$script:State.Custom.bins
            }
            extraDirs = @($script:State.ExtraDirs)
            extraSuffixes = @($script:State.ExtraSuffixes)
        }
        options = [ordered]@{
            autostart = [bool]$script:State.Options.autostart
            launch = [bool]$script:State.Options.launch
            startMenu = [bool]$script:State.Options.startMenu
            desktop = [bool]$script:State.Options.desktop
        }
    }
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($script:TempConfig, ($config | ConvertTo-Json -Depth 6), $utf8)

    $tasks = Get-El "TaskList"; $tasks.Children.Clear()
    $taskTexts = @(
        @("Copiando archivos de Spotlite", $script:State.InstallDir),
        @("Creando el índice de búsqueda", ((@($script:State.Folders | ForEach-Object { $_.Name })) -join ", ")),
        @($(if ($script:State.Options.autostart) { "Registrando inicio automático" } else { "Guardando preferencias" }), "Listo para tu usuario"),
        @("Preparando la bandeja y los accesos directos", "Ya casi está")
    )
    foreach ($t in $taskTexts) {
        $b = New-Object System.Windows.Controls.Border
        $b.Background = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#09FFFFFF"))
        $b.CornerRadius = New-Object System.Windows.CornerRadius 10
        $b.Padding = New-Thickness 10,8
        $b.Margin = New-Thickness 0,0,0,6
        $b.Opacity = 0.45
        $sp = New-Object System.Windows.Controls.StackPanel
        $a = New-Object System.Windows.Controls.TextBlock; $a.Text = $t[0]; $a.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#DFE6F1")); $a.FontSize = 12
        $s = New-Object System.Windows.Controls.TextBlock; $s.Text = $t[1]; $s.Foreground = New-Object System.Windows.Media.SolidColorBrush ([System.Windows.Media.ColorConverter]::ConvertFromString("#7B879B")); $s.FontSize = 10.5; $s.Margin = New-Thickness 0,1,0,0
        $s.TextTrimming = "CharacterEllipsis"
        [void]$sp.Children.Add($a); [void]$sp.Children.Add($s)
        $b.Child = $sp
        [void]$tasks.Children.Add($b)
    }
    Set-ProgressWidth 0
    (Get-El "ProgressPercent").Text = "0%"
    (Get-El "ProgressStage").Text = "Iniciando instalación..."
    Set-Step 5
    $psExe = Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"
    if (-not (Test-Path -LiteralPath $psExe)) { $psExe = "powershell.exe" }
    $psiArgs = "-NoProfile -ExecutionPolicy Bypass -File `"$($script:InstallReleasePath)`" -ConfigFile `"$($script:TempConfig)`""
    $sourceDirSafe = ([string]$script:SourceDir).TrimEnd([char]92, [char]'/')
    if ($sourceDirSafe) { $psiArgs += " -SourceDir `"$sourceDirSafe`"" }
    $psiArgs += " -StageLogPath `"$($script:TempStageLog)`""
    $script:InstallProc = Start-Process -FilePath $psExe -ArgumentList $psiArgs -WindowStyle Hidden -PassThru -RedirectStandardOutput $script:TaskListOutLog -RedirectStandardError $script:TaskListErrLog
    try { $null = $script:InstallProc.Handle } catch { }
    $script:InstallStarted = Get-Date
    $timer = New-Object System.Windows.Threading.DispatcherTimer
    $timer.Interval = New-Object System.TimeSpan 0,0,0,0,150
    $timer.Add_Tick({ Update-InstallProgress })
    $script:InstallTimer = $timer
    $timer.Start()
}

# Eventos
(Get-El "CloseBtn").Add_Click({ $script:Window.Close() })
(Get-El "TitleBar").Add_MouseLeftButtonDown({ param($s,$e) if ($e.ButtonState -eq "Pressed") { try { $script:Window.DragMove() } catch {} } })
(Get-El "AddFolderBtn").Add_Click({
    $picked = Show-FolderPicker $docs
    if ($picked) {
        if (-not (@($script:State.Folders) | Where-Object { $_.Path -ieq $picked })) {
            [void]$script:State.Folders.Add([pscustomobject]@{ Name = (Get-FolderName $picked); Path = $picked; Recommended = $false })
            Render-Folders
        }
    }
})
(Get-El "PickInstallBtn").Add_Click({
    $picked = Show-FolderPicker $script:State.InstallDir
    if ($picked) { $script:State.InstallDir = $picked; Update-Paths; Render-Summary }
})
(Get-El "PickDataBtn").Add_Click({
    $picked = Show-FolderPicker $script:State.DataDir
    if ($picked) { $script:State.DataDir = $picked; Update-Paths; Render-Summary }
})
foreach ($rb in @("ModeBalanced", "ModeAll", "ModeCustom")) {
    (Get-El $rb).Add_Checked({
        param($s, $e)
        $mode = switch ($s.Name) { "ModeBalanced" { "balanced" } "ModeAll" { "all" } default { "custom" } }
        $script:State.ExclusionsMode = $mode
        Sync-ExclusionsUI
    })
}
foreach ($cb in @("CustomBuild", "CustomDeps", "CustomTemp", "CustomBins")) {
    (Get-El $cb).Add_Click({
        param($s, $e)
        $map = @{ CustomBuild = "build"; CustomDeps = "deps"; CustomTemp = "temp"; CustomBins = "bins" }
        $script:State.Custom[$map[$s.Name]] = [bool]$s.IsChecked
    })
}
(Get-El "AddExtraExcludeBtn").Add_Click({ Add-ExtraExclude })
(Get-El "ExtraExcludeInput").Add_KeyDown({ param($s,$e) if ($e.Key -eq "Return") { Add-ExtraExclude; $e.Handled = $true } })
(Get-El "ExtraExcludeInput").Add_TextChanged({
    $value = (Get-El "ExtraExcludeInput").Text.Trim()
    if (-not $value) { return }
    $auto = Get-AutoExtraType $value
    if ($auto) { Set-ExtraTypeChoice $auto }
})
foreach ($opt in @("OptAutostart", "OptLaunch", "OptStartMenu", "OptDesktop")) {
    (Get-El $opt).Add_Click({
        param($s, $e)
        $map = @{ OptAutostart = "autostart"; OptLaunch = "launch"; OptStartMenu = "startMenu"; OptDesktop = "desktop" }
        $script:State.Options[$map[$s.Name]] = [bool]$s.IsChecked
    })
}

(Get-El "GhostBtn").Add_Click({
    $script:State = New-DefaultState
    Render
    if ($script:State.Folders.Count -eq 0) { Set-Step 1 } else { Set-Step 4 }
})
(Get-El "BackBtn").Add_Click({
    if ($script:Step -eq 5 -and $script:InstallFailed) {
        $script:InstallFailed = $false
        Set-Step 4
        return
    }
    switch ($script:Step) {
        4 { Set-Step 3 }
        6 { $script:Window.Close() }
        default { if ($script:Step -gt 0) { Set-Step ($script:Step - 1) } }
    }
})
(Get-El "NextBtn").Add_Click({
    if ($script:Step -eq 5 -and $script:InstallFailed) {
        Start-Installation
        return
    }
    switch ($script:Step) {
        0 { Set-Step 1 }
        1 {
            if ($script:State.Folders.Count -eq 0) {
                [System.Windows.MessageBox]::Show("Agrega al menos una carpeta para continuar.")
            } else {
                $missing = @($script:State.Folders | Where-Object { -not (Test-Path -LiteralPath $_.Path -PathType Container) })
                if ($missing.Count -gt 0) {
                    [System.Windows.MessageBox]::Show("Estas carpetas ya no existen:`n" + (($missing | ForEach-Object { $_.Path }) -join "`n") + "`n`nQuítalas o elige otras antes de continuar.")
                } else {
                    Set-Step 2
                }
            }
        }
        2 { Set-Step 3 }
        3 { Set-Step 4 }
        4 { Start-Installation }
        6 {
            $exe = Join-Path $script:State.InstallDir "spotlite.exe"
            if (Test-Path -LiteralPath $exe -PathType Leaf) { Start-Process -FilePath $exe }
            $script:Window.Close()
        }
    }
})

# Inicializar UI
Render
$script:Window.Add_Loaded({
    Update-Steps
})
$script:Window.Add_Closing({
    param($sender, $e)
    if ($script:InstallProc -and -not $script:InstallProc.HasExited) {
        if (-not $script:SmokeInstallConfig) {
            $answer = [System.Windows.MessageBox]::Show(
                $script:Window,
                "La instalación sigue en curso. ¿Quieres cerrar el asistente y cancelar la instalación?",
                "Instalar Spotlite",
                [System.Windows.MessageBoxButton]::YesNo,
                [System.Windows.MessageBoxImage]::Warning)
            if ($answer -ne [System.Windows.MessageBoxResult]::Yes) {
                $e.Cancel = $true
                return
            }
        }
        Stop-InstallProcess
    }
})
$script:Window.Add_Closed({
    if ($script:InstallTimer) { $script:InstallTimer.Stop() }
    Stop-InstallProcess
    Start-Sleep -Milliseconds 120
    foreach ($f in $script:TempFiles) {
        for ($attempt = 0; $attempt -lt 3; $attempt++) {
            if (-not (Test-Path -LiteralPath $f)) { break }
            Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $f) { Start-Sleep -Milliseconds 80 }
        }
    }
})

# Modo de prueba determinista del progreso de instalación/indexado.
if ($SmokeProgressProbe) {
    $rows = New-Object System.Collections.Generic.List[string]
    $samples = @(
        "Copiando binarios a C:\tmp\bin...",
        "Guardando datos y preferencias en C:\tmp\data...",
        "Indexando C:\tmp\docs… (10 carpetas · 120 archivos)",
        "Indexando C:\tmp\docs\proyectos… (45 carpetas · 480 archivos)",
        "Indexando apps de Windows…",
        "Guardando índice en disco…",
        "Índice listo: 480 entradas en 1.2 s.",
        "Registrando inicio automático...",
        "Creando acceso directo en Inicio...",
        "Abriendo Spotlite...",
        "Instalación completada."
    )
    foreach ($sample in $samples) {
        Apply-StageLines @("[STAGE] $sample")
        [void]$rows.Add("$((Get-El 'ProgressStage').Text)|$((Get-El 'ProgressDetail').Text)|$((Get-El 'ProgressPercent').Text)")
    }
    $probeDir = Split-Path -Parent $SmokeProgressProbe
    if ($probeDir -and -not (Test-Path -LiteralPath $probeDir)) { [void][IO.Directory]::CreateDirectory($probeDir) }
    [IO.File]::WriteAllText($SmokeProgressProbe, (($rows -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))
    $script:Window.Close()
    return
}

# Modo de prueba determinista del resumen y la pantalla final.
if ($SmokeSummaryProbe) {
    function Get-ElementTexts {
        param($Node)
        $texts = New-Object System.Collections.ArrayList
        if ($null -eq $Node) { return $texts }
        if ($Node -is [System.Windows.Controls.TextBlock] -and $Node.Text) { [void]$texts.Add([string]$Node.Text) }
        elseif ($Node -is [System.Windows.Controls.ContentControl] -and $Node.Content -is [string] -and $Node.Content) { [void]$texts.Add([string]$Node.Content) }
        if ($Node -is [System.Windows.Controls.Panel]) {
            foreach ($child in $Node.Children) {
                foreach ($txt in (Get-ElementTexts $child)) { [void]$texts.Add($txt) }
            }
        } elseif ($Node -is [System.Windows.Controls.Border] -and $Node.Child) {
            foreach ($txt in (Get-ElementTexts $Node.Child)) { [void]$texts.Add($txt) }
        } elseif ($Node -is [System.Windows.Controls.ContentControl] -and $Node.Content -is [System.Windows.UIElement]) {
            foreach ($txt in (Get-ElementTexts $Node.Content)) { [void]$texts.Add($txt) }
        }
        return $texts
    }
    $script:State.Folders.Clear()
    [void]$script:State.Folders.Add([pscustomobject]@{ Name = "Carpeta Resumen"; Path = "C:\tmp\resumen-prueba"; Recommended = $false })
    $script:State.ExclusionsMode = "custom"
    $script:State.Custom.build = $true
    $script:State.Custom.deps = $false
    $script:State.Custom.temp = $true
    $script:State.Custom.bins = $false
    Add-ExtraToState -Type "dir" -Value ".git"
    Add-ExtraToState -Type "ext" -Value ".zip"
    $script:State.Options.autostart = $false
    $script:State.Options.launch = $false
    $script:State.Options.startMenu = $true
    $script:State.Options.desktop = $true
    $script:State.InstallDir = "C:\tmp\resumen-install"
    $script:State.DataDir = "C:\tmp\resumen-data"
    Set-Step 4
    $summaryText = (@(Get-ElementTexts (Get-El "SummaryList")) -join "`n")
    Set-Step 6
    $doneText = (Get-El "DoneLead").Text + "`n" + (@(Get-ElementTexts (Get-El "DoneChips")) -join "`n")
    $probeText = "SUMMARY`n" + $summaryText + "`nDONE`n" + $doneText
    $probeDir = Split-Path -Parent $SmokeSummaryProbe
    if ($probeDir -and -not (Test-Path -LiteralPath $probeDir)) { [void][IO.Directory]::CreateDirectory($probeDir) }
    [IO.File]::WriteAllText($SmokeSummaryProbe, $probeText, (New-Object System.Text.UTF8Encoding($false)))
    $script:Window.Close()
    return
}

# Modo de prueba visual: renderiza un paso sin instalar nada y sale.
if ($SmokeInstallConfig) {
    $cfg = Get-Content -LiteralPath $SmokeInstallConfig -Raw -Encoding UTF8 | ConvertFrom-Json
    $script:State = New-DefaultState
    $script:State.Folders.Clear()
    foreach ($root in @($cfg.roots)) {
        $path = [string]$root
        [void]$script:State.Folders.Add([pscustomobject]@{ Name = (Get-FolderName $path); Path = $path; Recommended = $false })
    }
    if ($cfg.installDir) { $script:State.InstallDir = [string]$cfg.installDir }
    if ($cfg.dataDir) { $script:State.DataDir = [string]$cfg.dataDir }
    if ($cfg.exclusions) {
        $script:State.ExclusionsMode = [string]$cfg.exclusions.mode
        if ($cfg.exclusions.custom) {
            foreach ($key in @("build", "deps", "temp", "bins")) {
                $prop = $cfg.exclusions.custom.PSObject.Properties.Name | Where-Object { $_ -ieq $key }
                if ($prop) { $script:State.Custom[$key] = [bool]$cfg.exclusions.custom.$prop }
            }
        }
        foreach ($extra in @($cfg.exclusions.extraDirs)) { if ($extra) { Add-ExtraToState -Type "dir" -Value ([string]$extra) } }
        foreach ($extra in @($cfg.exclusions.extraSuffixes)) { if ($extra) { Add-ExtraToState -Type "ext" -Value ([string]$extra) } }
        foreach ($extra in @($cfg.exclusions.extraExcludes)) {
            if ($extra) {
                $classified = Classify-LegacyExtra ([string]$extra)
                if ($classified) { Add-ExtraToState -Type $classified.Type -Value $classified.Value }
            }
        }
    }
    if ($cfg.options) {
        foreach ($key in @("autostart", "launch", "startMenu", "desktop")) {
            $prop = $cfg.options.PSObject.Properties.Name | Where-Object { $_ -ieq $key }
            if ($prop) { $script:State.Options[$key] = [bool]$cfg.options.$prop }
        }
    }
    Render
    $script:Window.Opacity = 0
    $script:Window.ShowInTaskbar = $false
    $script:Window.ShowActivated = $false
    $script:Window.WindowStartupLocation = "Manual"
    $script:Window.Left = 0
    $script:Window.Top = 0
    Start-Installation
    [void]$script:Window.ShowDialog()
    if ($script:Step -ne 6) { throw "SmokeInstallConfig no llego a la pantalla final (paso $($script:Step))." }
    return
}

if ($SmokeTest -or $ScreenshotPath) {
    if ($ScreenshotStep -ge 0) { $script:Step = $ScreenshotStep; Render }
    if ($ScreenshotStep -eq 2 -and $ScreenshotPath -and $script:State.ExtraDirs.Count -eq 0 -and $script:State.ExtraSuffixes.Count -eq 0) {
        $script:State.ExclusionsMode = "custom"
        Add-ExtraToState -Type "dir" -Value ".git"
        Add-ExtraToState -Type "dir" -Value "node_modules"
        Add-ExtraToState -Type "ext" -Value ".zip"
        Render
    }
    if ($ScreenshotPath) {
        $script:Window.WindowStartupLocation = "Manual"
        $script:Window.Left = 20
        $script:Window.Top = 20
        $script:Window.ShowInTaskbar = $false
        $script:Window.ShowActivated = $false
        $script:Window.Show()
        $script:Window.UpdateLayout()
        $dispatcher = [System.Windows.Threading.Dispatcher]::CurrentDispatcher
        $dispatcher.Invoke([Action]{}, [System.Windows.Threading.DispatcherPriority]::Render)
        $width = [int]$script:Window.ActualWidth
        $height = [int]$script:Window.ActualHeight
        $rtb = New-Object System.Windows.Media.Imaging.RenderTargetBitmap($width, $height, 96, 96, [System.Windows.Media.PixelFormats]::Pbgra32)
        $rtb.Render($script:Window)
        $encoder = New-Object System.Windows.Media.Imaging.PngBitmapEncoder
        $encoder.Frames.Add([System.Windows.Media.Imaging.BitmapFrame]::Create($rtb))
        $dir = Split-Path -Parent $ScreenshotPath
        if ($dir -and -not (Test-Path -LiteralPath $dir)) { [void][IO.Directory]::CreateDirectory($dir) }
        $stream = [IO.File]::Open($ScreenshotPath, [IO.FileMode]::Create)
        try { $encoder.Save($stream) } finally { $stream.Dispose() }
        $script:Window.Close()
        return
    }
    if ($SmokeTest) {
        $script:Window.Close()
        return
    }
}

[void]$script:Window.ShowDialog()
