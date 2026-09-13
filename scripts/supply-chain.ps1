param([string]$Output = "target/m11-supply-chain.md")

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$cargo = Join-Path $env:USERPROFILE ".cargo/bin/cargo.exe"
if (-not (Test-Path (Join-Path $env:USERPROFILE ".cargo/bin/cargo-audit.exe"))) {
    & $cargo +nightly install cargo-audit --locked
    if ($LASTEXITCODE -ne 0) { throw "cargo-audit installation failed" }
}
if (-not (Test-Path (Join-Path $env:USERPROFILE ".cargo/bin/cargo-deny.exe"))) {
    & $cargo +nightly install cargo-deny --locked
    if ($LASTEXITCODE -ne 0) { throw "cargo-deny installation failed" }
}
& $cargo audit --deny warnings
if ($LASTEXITCODE -ne 0) { throw "dependency advisory audit failed" }
& $cargo deny check advisories licenses bans sources
if ($LASTEXITCODE -ne 0) { throw "dependency policy check failed" }
& (Join-Path $PSScriptRoot "generate-sbom.ps1")

$report = @"
# Wasmd M11 supply-chain report

| Gate | Result |
|---|---|
| RustSec `cargo audit --deny warnings` | passed |
| cargo-deny advisories/licenses/bans/sources | passed |
| SPDX 2.3 SBOM generation | passed |
"@
$report | Set-Content -LiteralPath (Join-Path $root $Output) -Encoding utf8
Write-Output $report
