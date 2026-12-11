# Builds the staged Laqtah tree and, when Inno Setup 6 is available, the Windows installer.
#
# Run on Windows 10/11 x64 with Rust MSVC and the Windows SDK. The Linux checkout cannot
# execute this script; see packaging/windows/README.md for the evidence the package must record.
[CmdletBinding()]
param(
    [string]$Version = "0.1.0",
    [string]$FfmpegDir = "",
    [string]$VcRuntimeDir = "",
    [string]$Iscc = "",
    [switch]$SkipBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
Set-Location $root

if (-not $SkipBuild) {
    Write-Host "== cargo build --release (laqtah-cli)"
    cargo build --release --locked -p laqtah-cli
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed"
    }
}

$exe = Join-Path $root "target\release\laqtah.exe"
if (-not (Test-Path $exe)) {
    throw "Missing $exe. Build first or drop -SkipBuild."
}

$stage = Join-Path $root "target\packaging\windows\stage"
if (Test-Path $stage) {
    Remove-Item -Recurse -Force $stage
}
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item $exe (Join-Path $stage "laqtah.exe")

if (-not $FfmpegDir) {
    $FfmpegDir = Join-Path $root "third_party\ffmpeg"
}
foreach ($tool in @("ffmpeg.exe", "ffprobe.exe")) {
    $source = Join-Path $FfmpegDir $tool
    if (-not (Test-Path $source)) {
        throw "Missing $tool. Pass -FfmpegDir pointing at the pinned FFmpeg build."
    }
    Copy-Item $source (Join-Path $stage $tool)
}

if ($VcRuntimeDir) {
    Copy-Item (Join-Path $VcRuntimeDir "*.dll") $stage
}

$model = Join-Path $root "third_party\rnnoise\std.rnnn"
if (Test-Path $model) {
    New-Item -ItemType Directory -Path (Join-Path $stage "models") -Force | Out-Null
    Copy-Item $model (Join-Path $stage "models\std.rnnn")
}

Write-Host "== staged version check"
& (Join-Path $stage "laqtah.exe") --version
if ($LASTEXITCODE -ne 0) {
    throw "The staged laqtah.exe did not start"
}

Write-Host "== sidecar check"
foreach ($tool in @("ffmpeg.exe", "ffprobe.exe")) {
    & (Join-Path $stage $tool) -version *> $null
    if ($LASTEXITCODE -ne 0) {
        throw "The staged $tool did not start"
    }
}

$lines = Get-ChildItem $stage -Recurse -File |
    Where-Object { $_.Name -ne "SHA256SUMS.txt" } |
    ForEach-Object {
        $hash = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower()
        "$hash  $($_.FullName.Substring($stage.Length + 1))"
    }
$lines | Set-Content (Join-Path $stage "SHA256SUMS.txt") -Encoding ascii

if (-not $Iscc) {
    $candidates = @()
    if (${env:ProgramFiles(x86)}) {
        $candidates += (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe")
    }
    if ($env:ProgramFiles) {
        $candidates += (Join-Path $env:ProgramFiles "Inno Setup 6\ISCC.exe")
    }
    $Iscc = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $Iscc) {
    Write-Host "Stage ready at $stage."
    Write-Host "Install Inno Setup 6 or pass -Iscc to build the installer."
    exit 0
}

Write-Host "== Inno Setup"
& $Iscc "/DAppVersion=$Version" (Join-Path $root "packaging\windows\laqtah.iss")
if ($LASTEXITCODE -ne 0) {
    throw "ISCC failed"
}
Write-Host "Installer written to target\packaging\windows\output"
