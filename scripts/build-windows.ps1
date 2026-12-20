<#
.SYNOPSIS
    Builds LAAB Windows native release artifacts (portable .exe and NSIS installer).

.DESCRIPTION
    Compiles `crates/laab-ui` in release mode with embedded icon and PE version
    metadata, copies the portable executable into `dist/`, optionally builds an
    NSIS per-user installer from `packaging/windows/laab.nsi`, and writes
    `dist/SHA256SUMS-windows.txt`.

.PARAMETER Version
    Override the version label used in artifact filenames and installer metadata.
    Defaults to `[workspace.package].version` in the root `Cargo.toml`.

.PARAMETER Target
    Rust target triple to build (default: `x86_64-pc-windows-msvc`).

.PARAMETER Installer
    Installer mode: `auto` (build NSIS if installed, otherwise warn and skip),
    `nsis` (require NSIS and fail if missing), or `none` (portable only).

.PARAMETER SkipTests
    Skip running `cargo test --workspace` before building.

.PARAMETER OutDir
    Output directory for packaged artifacts (default: `<repo>\dist`).
#>
[CmdletBinding()]
param(
    [string]$Version = '',
    [string]$Target = '',
    [ValidateSet('auto', 'nsis', 'none')]
    [string]$Installer = 'auto',
    [switch]$SkipTests,
    [string]$OutDir = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-WorkspaceVersion {
    param([string]$CargoTomlPath)
    $content = Get-Content -LiteralPath $CargoTomlPath -Raw
    $match = [regex]::Match($content, '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"')
    if (-not $match.Success) {
        throw "Could not read [workspace.package].version from $CargoTomlPath"
    }
    return $match.Groups[1].Value
}

function ConvertTo-ViVersion {
    param([string]$SemVer)
    $match = [regex]::Match($SemVer, '^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.]+)?$')
    if (-not $match.Success) {
        throw "Version '$SemVer' must look like 1.2.3 or 1.2.3-beta.1"
    }
    return "$($match.Groups[1].Value).$($match.Groups[2].Value).$($match.Groups[3].Value).0"
}

function Find-MakeNsis {
    $cmd = Get-Command 'makensis' -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }
    $candidates = @(
        "${env:ProgramFiles(x86)}\NSIS\makensis.exe",
        "$env:ProgramFiles\NSIS\makensis.exe"
    )
    foreach ($path in $candidates) {
        if ($path -and (Test-Path -LiteralPath $path)) {
            return $path
        }
    }
    return $null
}

function Ensure-PerlOnPath {
    # Prefer Strawberry Perl over Git/MSYS2 perl so openssl-sys (VC-WIN64A) succeeds.
    $strawberry = 'C:\Strawberry\perl\bin'
    if (Test-Path -LiteralPath (Join-Path $strawberry 'perl.exe')) {
        $current = Get-Command 'perl' -ErrorAction SilentlyContinue
        if (-not $current -or -not $current.Source.StartsWith($strawberry, [System.StringComparison]::OrdinalIgnoreCase)) {
            $env:PATH = "$strawberry;$env:PATH"
            Write-Host "    Prepended $strawberry to PATH for vendored OpenSSL"
        }
        return
    }
    if (Get-Command 'perl' -ErrorAction SilentlyContinue) {
        return
    }
    $gitPerl = "$env:ProgramFiles\Git\usr\bin"
    if ($gitPerl -and (Test-Path -LiteralPath (Join-Path $gitPerl 'perl.exe'))) {
        $env:PATH = "$gitPerl;$env:PATH"
        Write-Host "    Added $gitPerl to PATH for vendored OpenSSL"
    }
}

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$cargoToml = Join-Path $repoRoot 'Cargo.toml'
$iconPath = Join-Path $repoRoot 'desktop\src-tauri\icons\icon.ico'
$nsiScript = Join-Path $repoRoot 'packaging\windows\laab.nsi'

if (-not (Test-Path -LiteralPath $iconPath)) {
    throw "Missing Windows icon at $iconPath"
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    $Version = Get-WorkspaceVersion -CargoTomlPath $cargoToml
} else {
    $Version = $Version.TrimStart('v')
}
$viVersion = ConvertTo-ViVersion -SemVer $Version

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $repoRoot 'dist'
}

if ([string]::IsNullOrWhiteSpace($Target)) {
    $arch = switch ($env:PROCESSOR_ARCHITECTURE) {
        'ARM64' { 'arm64'; break }
        'x86'   { 'x86'; break }
        default { 'x64' }
    }
    $targetLabel = 'host'
    $buildArgs = @('build', '--release', '-p', 'laab-ui')
    $builtExe = Join-Path $repoRoot 'target\release\laab.exe'
} else {
    $arch = switch -Regex ($Target) {
        '^x86_64-'  { 'x64'; break }
        '^aarch64-' { 'arm64'; break }
        default     { 'x86' }
    }
    $targetLabel = $Target
    $buildArgs = @('build', '--release', '-p', 'laab-ui', '--target', $Target)
    $builtExe = Join-Path $repoRoot "target\$Target\release\laab.exe"
}

Push-Location $repoRoot
try {
    Ensure-PerlOnPath

    if (-not $SkipTests) {
        Write-Host "==> Running workspace tests"
        & cargo test --workspace
        if ($LASTEXITCODE -ne 0) {
            throw "cargo test --workspace failed with exit code $LASTEXITCODE"
        }
    }

    Write-Host "==> Building LAAB $Version ($targetLabel, release)"
    & cargo @buildArgs
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed with exit code $LASTEXITCODE"
    }

    if (-not (Test-Path -LiteralPath $builtExe)) {
        throw "Expected release binary not found at $builtExe"
    }

    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

    $portableName = "LAAB-$Version-windows-$arch-portable.exe"
    $portablePath = Join-Path $OutDir $portableName
    Copy-Item -LiteralPath $builtExe -Destination $portablePath -Force

    $artifacts = @($portablePath)

    $info = (Get-Item -LiteralPath $portablePath).VersionInfo
    Write-Host "    Portable: $portablePath"
    Write-Host "    Size:     $([math]::Round((Get-Item -LiteralPath $portablePath).Length / 1MB, 2)) MB"
    Write-Host "    Metadata: $($info.ProductName) $($info.ProductVersion) | $($info.FileDescription)"

    if ($Installer -ne 'none') {
        $makensis = Find-MakeNsis
        if (-not $makensis) {
            if ($Installer -eq 'nsis') {
                throw "NSIS (makensis.exe) not found. Install it via 'winget install NSIS.NSIS' or 'choco install nsis'."
            }
            Write-Warning "NSIS (makensis.exe) not found; skipping installer. Install via 'winget install NSIS.NSIS' or 'choco install nsis'."
        } else {
            Write-Host "==> Building NSIS installer with $makensis"
            $installerName = "LAAB-$Version-windows-$arch-setup.exe"
            $installerPath = Join-Path $OutDir $installerName
            if (Test-Path -LiteralPath $installerPath) {
                Remove-Item -LiteralPath $installerPath -Force
            }
            & $makensis `
                "/DVERSION=$Version" `
                "/DVI_VERSION=$viVersion" `
                "/DEXE_PATH=$portablePath" `
                "/DICON_PATH=$iconPath" `
                "/DOUT_FILE=$installerPath" `
                $nsiScript
            if ($LASTEXITCODE -ne 0) {
                throw "makensis failed with exit code $LASTEXITCODE"
            }
            Write-Host "    Installer: $installerPath"
            Write-Host "    Size:      $([math]::Round((Get-Item -LiteralPath $installerPath).Length / 1MB, 2)) MB"
            $artifacts += $installerPath
        }
    }

    $checksumPath = Join-Path $OutDir 'SHA256SUMS-windows.txt'
    $lines = foreach ($file in $artifacts) {
        $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
        $name = Split-Path -Leaf $file
        "$hash  $name"
    }
    Set-Content -LiteralPath $checksumPath -Value $lines -Encoding ascii
    Write-Host "==> Wrote checksums to $checksumPath"
} finally {
    Pop-Location
}
