#!/usr/bin/env pwsh
# Changed for Aere Agents.
# Build Windows packages from a release build:
#   - portable zip with the binaries, web client and licences
#   - Inno Setup 6.7.4 installer when ISCC is available
# Names, bundle identifier, homepage, data folder and icon come from
# packaging/app.conf; the version comes from [workspace.package] in Cargo.toml.
[CmdletBinding()]
param(
    [string]$Profile = "",
    [string]$BinDir = "",
    [string]$WebDir = "",
    [string]$OutDir = "",
    [string]$Version = "",
    [string]$Iscc = "",
    [switch]$DryRun,
    [switch]$SkipZip,
    [switch]$SkipInstaller
)

$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$AppConf = Join-Path $Root 'packaging\app.conf'
$InnoVersion = '6.7.4'
$Docs = @('LICENSE', 'LICENSE-APACHE', 'THIRD_PARTY_NOTICES.md')

$Config = @{}
foreach ($raw in Get-Content -LiteralPath $AppConf -Encoding UTF8) {
    $line = $raw.Trim()
    if ($line -eq '' -or $line.StartsWith('#')) { continue }
    $eq = $line.IndexOf('=')
    if ($eq -lt 1) { throw "$AppConf`: expected KEY=`"value`"" }
    $key = $line.Substring(0, $eq).Trim()
    $val = $line.Substring($eq + 1).Trim()
    if ($val.Length -ge 2 -and (($val.StartsWith('"') -and $val.EndsWith('"')) -or ($val.StartsWith("'") -and $val.EndsWith("'")))) {
        $val = $val.Substring(1, $val.Length - 2)
    }
    if (-not $key -or -not $val) { throw "$AppConf`: empty key or value" }
    $Config[$key] = $val
}

function Get-Conf([string]$Key) {
    if (-not $Config.ContainsKey($Key) -or [string]::IsNullOrWhiteSpace($Config[$Key])) {
        throw "$AppConf`: missing $Key"
    }
    return $Config[$Key]
}

$AppName = Get-Conf 'APP_NAME'
$BundleId = Get-Conf 'APP_BUNDLE_ID'
$ExeName = Get-Conf 'APP_EXECUTABLE'
$DaemonName = Get-Conf 'APP_DAEMON'
$DataDir = Get-Conf 'APP_DATA_DIR'
$Homepage = (Get-Conf 'APP_HOMEPAGE').TrimEnd('/')
$SupportURL = "$Homepage/issues"
$WindowsIcon = Get-Conf 'APP_WINDOWS_ICON'

$DetectedVersion = ''
$inWorkspacePackage = $false
foreach ($raw in Get-Content -LiteralPath (Join-Path $Root 'Cargo.toml') -Encoding UTF8) {
    $line = $raw.Trim()
    if ($line.StartsWith('[')) {
        $inWorkspacePackage = ($line -eq '[workspace.package]')
        continue
    }
    if ($inWorkspacePackage -and $line -match '^version\s*=\s*"([^"]+)"\s*$') {
        $DetectedVersion = $Matches[1]
        break
    }
}
if (-not $DetectedVersion) { throw 'Cargo.toml: no version in [workspace.package]' }
if ([string]::IsNullOrWhiteSpace($Version)) { $Version = $DetectedVersion }

function Resolve-FullPath([string]$Given, [string]$Default) {
    if ([string]::IsNullOrWhiteSpace($Given)) { return [System.IO.Path]::GetFullPath($Default) }
    if ([System.IO.Path]::IsPathRooted($Given)) { return [System.IO.Path]::GetFullPath($Given) }
    return [System.IO.Path]::GetFullPath((Join-Path (Get-Location).Path $Given))
}

if (-not [string]::IsNullOrWhiteSpace($BinDir) -and -not [string]::IsNullOrWhiteSpace($Profile)) {
    throw 'pass either -Profile or -BinDir, not both'
}
if ([string]::IsNullOrWhiteSpace($BinDir)) {
    if ([string]::IsNullOrWhiteSpace($Profile)) {
        $Profile = if (-not [string]::IsNullOrWhiteSpace($env:AERE_PROFILE)) { $env:AERE_PROFILE } else { 'dist' }
    }
    if ($Profile -ne 'dist' -and $Profile -ne 'release') {
        throw "-Profile must be 'dist' or 'release' (got: $Profile)"
    }
    $BinDir = Resolve-FullPath '' (Join-Path $Root "target\$Profile")
} else {
    $BinDir = Resolve-FullPath $BinDir (Join-Path $Root 'target\dist')
}
$WebDir = Resolve-FullPath $WebDir (Join-Path $Root 'target\web')
$OutDir = Resolve-FullPath $OutDir (Join-Path $Root 'target\dist\windows')
$iconPath = Join-Path $Root $WindowsIcon

function Assert-File([string]$Path, [string]$What) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "missing ${What}: $Path"
    }
    if ((Get-Item -LiteralPath $Path).Length -le 0) {
        throw "empty ${What}: $Path"
    }
}

Assert-File (Join-Path $BinDir "$ExeName.exe") 'release binary'
Assert-File (Join-Path $BinDir "$DaemonName.exe") 'release daemon binary'
Assert-File (Join-Path $WebDir 'index.html') 'release web client (index.html)'
$wasm = Get-ChildItem -LiteralPath $WebDir -File -ErrorAction SilentlyContinue |
    Where-Object { ($_.Name -like '*.wasm' -or $_.Name -like '*.wasm.br') -and $_.Length -gt 0 }
if (-not $wasm) { throw "missing wasm in release web client: $WebDir" }
foreach ($doc in $Docs) { Assert-File (Join-Path $Root $doc) $doc }
Assert-File $iconPath 'Windows icon'
Assert-File (Join-Path $Root 'packaging\windows\app.iss') 'Inno Setup script'

$ArtifactSlug = ($AppName -replace '\s+', '-')
$PackageSlug = $ArtifactSlug.ToLowerInvariant()
$zipPath = Join-Path $OutDir "$ArtifactSlug-windows-x64.zip"
$installerBase = "$ArtifactSlug-windows-x64-setup"
$installerPath = Join-Path $OutDir "$installerBase.exe"

function Find-Iscc([string]$Given) {
    $candidates = @()
    if (-not [string]::IsNullOrWhiteSpace($Given)) { $candidates += $Given }
    $pf86 = ${env:ProgramFiles(x86)}
    if ($pf86) { $candidates += (Join-Path $pf86 'Inno Setup 6\ISCC.exe') }
    if ($env:ProgramFiles) { $candidates += (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe') }
    $found = Get-Command 'ISCC.exe' -ErrorAction SilentlyContinue
    if ($found) { $candidates += $found.Source }
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            return (Resolve-Path -LiteralPath $candidate).Path
        }
    }
    return ''
}

function Get-IsccVersion([string]$Path) {
    $info = (Get-Item -LiteralPath $Path).VersionInfo
    $value = $info.ProductVersion
    if (-not $value) { $value = $info.FileVersion }
    return [string]$value
}

$isccPath = ''
if (-not $SkipInstaller) {
    $isccPath = Find-Iscc $Iscc
    if (-not $isccPath) {
        if ($DryRun) {
            Write-Warning "Inno Setup $InnoVersion not found; installer would be skipped"
        } else {
            throw "Inno Setup $InnoVersion (ISCC.exe) not found; pass -Iscc, install the pinned Inno Setup, or pass -SkipInstaller"
        }
    } else {
        $foundVersion = Get-IsccVersion $isccPath
        if (-not $foundVersion.StartsWith($InnoVersion)) {
            throw "ISCC at $isccPath is Inno Setup $foundVersion, expected $InnoVersion (see packaging\windows\README.md)"
        }
    }
}

Write-Host "$AppName $Version ($PackageSlug, windows-x64)"
Write-Host "  bundles:  $BundleId"
Write-Host "  binaries: $BinDir"
Write-Host "  web:      $WebDir"
Write-Host "  output:   $OutDir"
if (-not $SkipZip) { Write-Host "  would build: $zipPath" } else { Write-Host '  skipping zip (-SkipZip)' }
if (-not $SkipInstaller) {
    Write-Host "  would build: $installerPath"
} else {
    Write-Host '  skipping installer (-SkipInstaller)'
}

if ($DryRun) {
    Write-Host 'dry-run: configuration and inputs are valid'
    exit 0
}

New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$stageParent = Join-Path $OutDir '.stage'
if (Test-Path -LiteralPath $stageParent) {
    Remove-Item -LiteralPath $stageParent -Recurse -Force
}
$stage = Join-Path $stageParent $AppName
New-Item -ItemType Directory -Path $stage -Force | Out-Null
Copy-Item -LiteralPath (Join-Path $BinDir "$ExeName.exe") -Destination (Join-Path $stage "$ExeName.exe") -Force
Copy-Item -LiteralPath (Join-Path $BinDir "$DaemonName.exe") -Destination (Join-Path $stage "$DaemonName.exe") -Force
$webStage = Join-Path $stage 'web'
New-Item -ItemType Directory -Path $webStage -Force | Out-Null
Get-ChildItem -LiteralPath $WebDir -Force | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination $webStage -Recurse -Force
}
foreach ($doc in $Docs) {
    Copy-Item -LiteralPath (Join-Path $Root $doc) -Destination (Join-Path $stage $doc) -Force
}

$outputs = @()
if (-not $SkipZip) {
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    Compress-Archive -LiteralPath $stage -DestinationPath $zipPath -CompressionLevel Optimal -Force
    if (-not (Test-Path -LiteralPath $zipPath)) { throw "zip not written: $zipPath" }
    $outputs += $zipPath
    Write-Host "built $zipPath"
}

if (-not $SkipInstaller) {
    if (Test-Path -LiteralPath $installerPath) { Remove-Item -LiteralPath $installerPath -Force }
    $isccArgs = @(
        "/DAppName=$AppName",
        "/DAppVersion=$Version",
        "/DSourceDir=$stage",
        "/DOutputDir=$OutDir",
        "/DOutputBaseFilename=$installerBase",
        "/DExeName=$ExeName",
        "/DDaemonName=$DaemonName",
        "/DDataDir=$DataDir",
        "/DIconFile=$iconPath",
        "/DHomepage=$Homepage",
        "/DSupportURL=$SupportURL"
    )
    & $isccPath @isccArgs (Join-Path $Root 'packaging\windows\app.iss')
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed with exit code $LASTEXITCODE" }
    if (-not (Test-Path -LiteralPath $installerPath)) { throw "installer not written: $installerPath" }
    $outputs += $installerPath
    Write-Host "built $installerPath"
}

if (Test-Path -LiteralPath $stageParent) {
    Remove-Item -LiteralPath $stageParent -Recurse -Force
}

if ($outputs.Count -gt 0) {
    $sumPath = Join-Path $OutDir 'SHA256SUMS.txt'
    $lines = foreach ($file in ($outputs | Sort-Object)) {
        $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  $(Split-Path -Leaf $file)"
    }
    $text = ($lines -join "`n") + "`n"
    $utf8NoBom = New-Object -TypeName System.Text.UTF8Encoding -ArgumentList $false
    [System.IO.File]::WriteAllText($sumPath, $text, $utf8NoBom)
    Write-Host "checksums: $sumPath"
} else {
    Write-Host 'no packages were built'
}
