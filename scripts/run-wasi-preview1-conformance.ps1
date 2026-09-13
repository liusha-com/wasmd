param(
    [string]$Report = "",
    [string]$Checkout = ""
)

$ErrorActionPreference = "Stop"
$RepositoryRoot = Split-Path -Parent $PSScriptRoot
$Revision = "9f80ca35444cfd9e63100725615140a346652e6c"
if ([string]::IsNullOrWhiteSpace($Checkout)) {
    $Checkout = Join-Path $RepositoryRoot "target\wasi-testsuite-$Revision"
}
if ([string]::IsNullOrWhiteSpace($Report)) {
    $Report = Join-Path $RepositoryRoot "target\m14-8-wasi-preview1.md"
}

if (-not (Test-Path -LiteralPath (Join-Path $Checkout ".git"))) {
    git clone --filter=blob:none --no-checkout https://github.com/WebAssembly/wasi-testsuite.git $Checkout
    if ($LASTEXITCODE -ne 0) { throw "failed to clone wasi-testsuite" }
}

git -C $Checkout fetch --depth 1 origin $Revision
if ($LASTEXITCODE -ne 0) { throw "failed to fetch locked wasi-testsuite revision $Revision" }
git -C $Checkout checkout --detach $Revision
if ($LASTEXITCODE -ne 0) { throw "failed to checkout locked wasi-testsuite revision $Revision" }
$ActualRevision = (git -C $Checkout rev-parse HEAD).Trim()
if ($ActualRevision -ne $Revision) {
    throw "wasi-testsuite revision mismatch: expected $Revision, got $ActualRevision"
}

cargo run --quiet --manifest-path (Join-Path $RepositoryRoot "Cargo.toml") -p wasmd-cli -- test-wasi (Join-Path $Checkout "tests") --revision $Revision --report $Report
if ($LASTEXITCODE -ne 0) { throw "WASI Preview 1 conformance failed" }
Write-Host "Report: $Report"
