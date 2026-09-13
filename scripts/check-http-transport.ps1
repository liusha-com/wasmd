[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    $metadataText = & cargo metadata --format-version 1 --no-deps --locked --offline
    if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed' }
    $metadata = $metadataText | ConvertFrom-Json
    $cli = @($metadata.packages | Where-Object name -eq 'wasmd-cli')
    if ($cli.Count -ne 1) { throw 'Expected one wasmd-cli package' }
    $dependency = @($cli[0].dependencies | Where-Object rename -eq 'tiny_http')
    if ($dependency.Count -ne 1 -or $dependency[0].name -ne 'wasmd-tiny-http' -or
        $dependency[0].req -ne '=0.12.0-wasmd.1') {
        throw 'CLI must explicitly and exactly depend on wasmd-tiny-http 0.12.0-wasmd.1'
    }
    if (@($cli[0].dependencies | Where-Object name -eq 'tiny_http').Count -ne 0) {
        throw 'Unpatched upstream transport must not be a CLI dependency'
    }
    $manifestText = & cargo read-manifest --manifest-path vendor/tiny_http/Cargo.toml
    if ($LASTEXITCODE -ne 0) { throw 'Transport manifest inspection failed' }
    $manifest = $manifestText | ConvertFrom-Json
    if ($manifest.name -ne $dependency[0].name -or $manifest.version -ne '0.12.0-wasmd.1' -or
        $manifest.license -ne 'MIT OR Apache-2.0') {
        throw 'Fork identity/license does not match the public dependency contract'
    }
    $files = @(& cargo package --manifest-path vendor/tiny_http/Cargo.toml --allow-dirty --list --offline)
    if ($LASTEXITCODE -ne 0) { throw 'Transport package inventory failed' }
    $files = @($files | ForEach-Object { $_.Replace('\', '/') })
    foreach ($required in @('Cargo.toml', 'LICENSE-MIT', 'LICENSE-APACHE', 'README.md',
        'WASMD_PATCH.md', 'src/lib.rs', 'src/util/task_pool.rs')) {
        if ($files -notcontains $required) { throw "Transport package omits $required" }
    }
    $target = Join-Path $projectRoot 'target'
    New-Item -ItemType Directory -Force -Path $target | Out-Null
    $testBinary = Join-Path $target 'm20-5-task-pool-tests.exe'
    & rustc --edition 2018 --test vendor/tiny_http/src/util/task_pool.rs -o $testBinary
    if ($LASTEXITCODE -ne 0) { throw 'Transport regression compilation failed' }
    & $testBinary
    if ($LASTEXITCODE -ne 0) { throw 'Transport scheduling regression failed' }
    [ordered]@{
        schema_version = 1
        package = $manifest.name
        version = $manifest.version
        cli_alias = 'tiny_http'
        cli_requirement = $dependency[0].req
        license = $manifest.license
        package_files = $files
        task_pool_sha256 = (Get-FileHash vendor/tiny_http/src/util/task_pool.rs -Algorithm SHA256).Hash
        regression = 'passed'
        publication_performed = $false
        note = 'Checks local dependency identity, Cargo package inventory, licenses and scheduling regression. Does not publish or prove crates.io name ownership/availability.'
    } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $target 'm20-5-http-transport.json') -Encoding UTF8
    Write-Output 'HTTP transport dependency and package contract passed (no publication performed).'
} finally {
    Pop-Location
}
