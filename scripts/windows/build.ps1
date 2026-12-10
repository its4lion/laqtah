# Build on Windows. Not executed on the Linux development machine; the plan
# (plan/windows.md) records the gate this belongs to.
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

Write-Host "== cargo build (release)"
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { throw "cargo build failed with $LASTEXITCODE" }

Write-Host "== the binary exists"
$binary = Join-Path (Get-Location) "target/release/laqtah.exe"
if (-not (Test-Path $binary)) { throw "expected $binary" }

Write-Host "== done: $binary"
