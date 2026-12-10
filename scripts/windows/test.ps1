# Run the full quality gate on Windows. Not executed on the Linux development
# machine; the plan (plan/windows.md) records the gate this belongs to.
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

Write-Host "== cargo fmt"
cargo fmt --all -- --check
if ($LASTEXITCODE -ne 0) { throw "cargo fmt failed with $LASTEXITCODE" }

Write-Host "== cargo clippy"
cargo clippy --all-targets --all-features --locked -- -D warnings
if ($LASTEXITCODE -ne 0) { throw "cargo clippy failed with $LASTEXITCODE" }

Write-Host "== cargo test"
cargo test --locked -- --test-threads=1
if ($LASTEXITCODE -ne 0) { throw "cargo test failed with $LASTEXITCODE" }

Write-Host "== done"
