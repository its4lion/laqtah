# Run the full quality gate on Windows. Not executed on the Linux development
# machine; the plan (docs/windows.md) records the gate this belongs to.
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

Write-Host "== cargo fmt"
cargo fmt --all -- --check
if ($LASTEXITCODE -ne 0) { throw "cargo fmt failed with $LASTEXITCODE" }

Write-Host "== cargo clippy"
cargo clippy --all-targets --all-features --locked -- -D warnings
if ($LASTEXITCODE -ne 0) { throw "cargo clippy failed with $LASTEXITCODE" }

Write-Host "== cargo nextest"
if (-not (Get-Command cargo-nextest -ErrorAction SilentlyContinue)) {
    throw "cargo-nextest is required: cargo install cargo-nextest --locked"
}
cargo nextest run --locked --test-threads 1
if ($LASTEXITCODE -ne 0) { throw "cargo nextest failed with $LASTEXITCODE" }

Write-Host "== done"
