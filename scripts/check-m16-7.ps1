[CmdletBinding()]
param(
    [string]$ComponentModelRoot = "target/component-model-d98a0c4",
    [switch]$SkipReproducible
)

$ErrorActionPreference = 'Stop'
$ProjectRoot = [IO.Path]::GetFullPath((Split-Path -Parent $PSScriptRoot))
$Cargo = Join-Path $env:USERPROFILE '.cargo/bin/cargo.exe'
if (-not (Test-Path -LiteralPath $Cargo)) { throw "cargo not found at $Cargo" }
$ComponentRoot = [IO.Path]::GetFullPath((Join-Path $ProjectRoot $ComponentModelRoot))
if (-not (Test-Path -LiteralPath $ComponentRoot -PathType Container)) {
    throw "Component Model checkout not found at $ComponentRoot"
}
$Inventory = Join-Path $ProjectRoot 'spec/wasi-02-inventory.json'
$Contract = Get-Content -LiteralPath $Inventory -Raw | ConvertFrom-Json
if ($Contract.schema -ne 'wasmd.wasi-02-inventory/v1') {
    throw "unexpected WASI inventory schema: $($Contract.schema)"
}

& $Cargo fmt --all -- --check
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& $Cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& $Cargo test --workspace --all-features --locked
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& $Cargo run --locked -p wasmd-cli -- test-component $ComponentRoot `
    --revision d98a0c4553fba25d707810777a589bf17a068db6 `
    --report (Join-Path $ProjectRoot 'target/m16-7-component-model.md') --json
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& $Cargo deny check
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& (Join-Path $PSScriptRoot 'generate-sbom.ps1')
if (-not $SkipReproducible) {
    & (Join-Path $PSScriptRoot 'reproducible-build.ps1') -Output 'target/m16-7-reproducible.md'
}
Write-Host 'M16.7 release contract gates passed.'
