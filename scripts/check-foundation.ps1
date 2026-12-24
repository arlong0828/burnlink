$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)

cargo fetch
if ($LASTEXITCODE -ne 0) { throw 'Dependency download failed.' }
cargo fmt --all -- --check
if ($LASTEXITCODE -ne 0) { throw 'Formatting check failed.' }
cargo check --workspace --locked
if ($LASTEXITCODE -ne 0) { throw 'Compilation check failed.' }
cargo clippy --workspace --all-targets --locked -- -D warnings
if ($LASTEXITCODE -ne 0) { throw 'Clippy failed.' }
cargo test --workspace --locked
if ($LASTEXITCODE -ne 0) { throw 'Tests failed.' }
Write-Output 'Foundation checks passed. This does not validate database integration or production readiness.'
