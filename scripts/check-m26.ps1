param([string]$Output = 'target/m26-local')
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Output | Out-Null
function Invoke-Gate([string]$Name, [scriptblock]$Command) {
    & $Command 2>&1 | Tee-Object -FilePath (Join-Path $Output "$Name.log")
    if ($LASTEXITCODE -ne 0) { throw "$Name failed ($LASTEXITCODE)" }
}
Invoke-Gate 'toolchain' { rustc -vV }
Invoke-Gate 'format' { cargo fmt --all -- --check }
Invoke-Gate 'clippy' { cargo clippy --locked -p wasmd --test hardening -- -D warnings }
Invoke-Gate 'properties' { cargo test --locked -p wasmd --test hardening }
Invoke-Gate 'regressions' { cargo test --locked -p wasmd --test instance_pool --test shared_memory --test atomic_waits --test gc_policy }
Invoke-Gate 'sbom' { pwsh -NoProfile -File scripts/generate-sbom.ps1 -Output "$Output/wasmd.spdx.json" -Target x86_64-pc-windows-msvc -Package wasmd-cli }
$sbom = Get-Content (Join-Path $Output 'wasmd.spdx.json') -Raw | ConvertFrom-Json
$ids = @($sbom.packages.SPDXID)
if (($ids | Sort-Object -Unique).Count -ne $ids.Count) { throw 'Duplicate SPDX identifiers' }
foreach ($relationship in $sbom.relationships) {
    if ($relationship.relatedSpdxElement -notin $ids) { throw 'Dangling SPDX relationship' }
    if ($relationship.spdxElementId -ne 'SPDXRef-DOCUMENT' -and $relationship.spdxElementId -notin $ids) { throw 'Dangling SPDX source' }
}
if ($sbom.spdxVersion -ne 'SPDX-2.3' -or 'wasmd-cli' -notin $sbom.packages.name) { throw 'Missing SBOM root or version' }
if ('wasmd-bench' -in $sbom.packages.name) { throw 'Unrelated workspace member in release inventory' }
Write-Output "M26 local gates passed; remote platforms, long campaigns and release attestations require separate evidence."
