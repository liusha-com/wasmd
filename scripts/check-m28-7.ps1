[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string] $PythonExecutable,
    [Parameter(Mandatory = $true)][string] $WasiSpecRoot,
    [Parameter(Mandatory = $true)][string] $ComponentSpecRoot,
    [Parameter(Mandatory = $true)][string] $WasmtimeExecutable,
    [Parameter(Mandatory = $true)][string] $WasmToolsExecutable,
    [string] $FixtureToolchain = "stable"
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$PythonExecutable = (Get-Command $PythonExecutable -ErrorAction Stop).Source
$WasiSpecRoot = (Resolve-Path -LiteralPath $WasiSpecRoot).Path
$ComponentSpecRoot = (Resolve-Path -LiteralPath $ComponentSpecRoot).Path
$outputRoot = Join-Path $projectRoot ('target/m28-7-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $outputRoot | Out-Null
function Invoke-Gate {
    param([string] $Program, [string[]] $Arguments, [string] $Name)
    $previousPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $Program @Arguments *> (Join-Path $outputRoot "$Name.log")
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = $previousPreference }
    if ($code -ne 0) {
        Get-Content (Join-Path $outputRoot "$Name.log") -Tail 35 | Write-Host
        throw "$Name failed (exit $code); reports: $outputRoot"
    }
    Write-Host "$Name passed"
}
Push-Location $projectRoot
try {
    Write-Host "Reports: $outputRoot"
    Invoke-Gate $PythonExecutable @('scripts/check-wasi-031-baseline.py', '--self-test') 'checker-tests'
    Invoke-Gate $PythonExecutable @('scripts/check-wasi-031-baseline.py', 'spec/wasi-031-upgrade.json', $WasiSpecRoot, $ComponentSpecRoot) 'source-identity'
    Invoke-Gate rustc @('-Vv') 'rust'
    Invoke-Gate $PythonExecutable @('scripts/generate-wasi-031-contract.py', $WasiSpecRoot, '--check') 'wit-snapshot-identity'
    Invoke-Gate $PythonExecutable @('-m', 'unittest', 'discover', '-s', 'scripts', '-p', 'test_component_cost_031.py', '-v') 'cost-checker'
    Invoke-Gate $PythonExecutable @('-m', 'unittest', 'discover', '-s', 'scripts', '-p', 'test_check_component_fuzz_031.py', '-v') 'fuzz-checker'
    Invoke-Gate cargo @('test', '-p', 'wasmd', '--test', 'component_hardening', '--all-features', '--locked', '-j', '1') 'component-structured'
    Invoke-Gate cargo @('test', '-p', 'wasmd', '--test', 'map_abi', '--all-features', '--locked', '-j', '1') 'map-lifecycle-cancel'
    Invoke-Gate cargo @('clippy', '-p', 'wasmd-bench', '--bin', 'wasmd-component-cost', '--all-features', '--locked', '-j', '1', '--', '-D', 'warnings') 'cost-probe-clippy'
    Invoke-Gate cargo @('test', '-p', 'wasmd-wasi-02', '--lib', 'contract_031', '--locked', '-j', '1') 'stable-wit-diff'
    Invoke-Gate cargo @('test', '-p', 'wasmd-wasi-02', '--lib', 'wasi_031', '--locked', '-j', '1') 'http-filesystem-031'
    Invoke-Gate cargo @('test', '-p', 'wasmd-wasi-03', '--test', 'versioned_031', '--locked', '-j', '1') 'versioned-host'
    Invoke-Gate cargo @('test', '-p', 'wasmd-cli', '--test', 'wasi_031', '--locked', '-j', '1') 'cli-command-031'
    Invoke-Gate cargo @('test', '-p', 'wasmd-cli', '--bin', 'wasmd', 'serve_routes_031', '--locked', '-j', '1') 'cli-serve-031'
    Invoke-Gate cargo @('test', '-p', 'wasmd', '-p', 'wasmd-runtime', '-p', 'wasmd-cranelift', '-p', 'wasmd-component-binary', '-p', 'wasmd-component-validation', '-p', 'wasmd-wit', '-p', 'wasmd-canonical-abi', '-p', 'wasmd-wasi-02', '-p', 'wasmd-wasi-03', '-p', 'wasmd-cli', '-p', 'wasmd-spec-test', '--all-features', '--locked', '-j', '1') 'related-regression'
    Invoke-Gate cargo @('test', '-p', 'wasmd', '--no-default-features', '--test', 'component_annotations', '--locked', '-j', '1') 'annotations-interpreter-only'
    Invoke-Gate cargo @('clippy', '-p', 'wasmd', '-p', 'wasmd-cli', '-p', 'wasmd-wit', '-p', 'wasmd-wasi-02', '-p', 'wasmd-wasi-03', '-p', 'wasmd-component-validation', '--all-targets', '--all-features', '--locked', '-j', '1', '--', '-D', 'warnings') 'clippy'
    Invoke-Gate cargo @('clippy', '-p', 'wasmd', '--all-targets', '--no-default-features', '--locked', '-j', '1', '--', '-D', 'warnings') 'clippy-interpreter'
    Invoke-Gate cargo @('fmt', '--all', '--', '--check') 'format'
    Invoke-Gate git @('diff', '--check') 'diff-check'
    Invoke-Gate cargo @('build', '-p', 'wasmd-cli', '--locked', '-j', '1') 'build-cli'
    $runner = Join-Path $projectRoot 'target/debug/wasmd.exe'
    Invoke-Gate cargo @("+$FixtureToolchain", 'fmt', '--manifest-path', 'examples/interop/m28-6/Cargo.toml', '--all', '--', '--check') 'fixture-format'
    Invoke-Gate $PythonExecutable @('scripts/interop_031.py', '--wasmd', $runner, '--wasmtime', $WasmtimeExecutable, '--wasm-tools', $WasmToolsExecutable, '--toolchain', $FixtureToolchain, '--output', (Join-Path $outputRoot 'interop')) 'application-interop'
    foreach ($profile in @('sync', 'async')) {
        $report = Join-Path $outputRoot "component-$profile.md"
        $arguments = @('test-component', $ComponentSpecRoot, '--revision', 'd98a0c4553fba25d707810777a589bf17a068db6', '--report', $report, '--json')
        if ($profile -eq 'async') { $arguments += '--async' }
        Invoke-Gate $runner $arguments "component-$profile"
        $summary = Get-Content (Join-Path $outputRoot "component-$profile.log") -Raw | ConvertFrom-Json
        $expectedPassed = if ($profile -eq 'sync') { 1118 } else { 259 }
        $expectedDisputed = if ($profile -eq 'sync') { 0 } else { 55 }
        $expectedFiles = if ($profile -eq 'sync') { 29 } else { 35 }
        $reportText = Get-Content $report -Raw
        if ($summary.passed -ne $expectedPassed -or $summary.disputed -ne $expectedDisputed -or
            $summary.files -ne $expectedFiles -or $summary.failed -ne 0 -or $summary.skipped -ne 0 -or
            $reportText -notmatch '(?m)^- Deferred directives: 0\r?$') {
            throw "Component $profile baseline totals changed; review $report"
        }
    }
    Copy-Item spec/wasi-031-upgrade.json -Destination $outputRoot
    $files = @('Cargo.lock', 'scripts/check-m28-7.ps1', 'scripts/fuzz-component-031.sh', 'scripts/component_cost_031.py',
        'crates/wasmd/tests/support/component_hardening.rs', 'crates/wasmd/tests/component_hardening.rs', 'crates/wasmd-bench/src/component_cost.rs',
        'fuzz/fuzz_targets/component_map.rs', 'fuzz/fuzz_targets/component_annotations.rs', 'fuzz/Cargo.toml', 'fuzz/Cargo.lock', 'scripts/interop_031.py', 'examples/interop/m28-6/Cargo.lock',
        'examples/interop/m28-6/toolchain.json', 'scripts/generate-wasi-031-contract.py', 'spec/wasi-031-upgrade.json',
        'crates/wasmd/src/component_runtime.rs', 'crates/wasmd/src/component_runtime/contracts.rs', 'crates/wasmd/src/component_runtime/value_projections.rs',
        'crates/wasmd-component-validation/src/projections.rs', 'crates/wasmd-component-validation/src/lib.rs', 'crates/wasmd-component-types/src/lib.rs',
        'crates/wasmd-wit/src/lib.rs', 'crates/wasmd-wasi-02/src/contract_031.rs', 'crates/wasmd-wasi-02/src/lib.rs',
        'crates/wasmd-wasi-02/src/filesystem.rs', 'crates/wasmd-wasi-02/src/filesystem/streams_03.rs',
        'crates/wasmd-wasi-02/src/http.rs', 'crates/wasmd-wasi-02/src/stdio_03.rs', 'crates/wasmd-wasi-02/src/sockets.rs',
        'crates/wasmd-wasi-03/src/lib.rs', 'crates/wasmd-wasi-03/tests/versioned_031.rs',
        'crates/wasmd-cli/src/main.rs', 'crates/wasmd-cli/src/server.rs', 'crates/wasmd-cli/tests/wasi_031.rs', 'examples/component/wasi031-command.wat')
    Copy-Item crates/wasmd-wasi-02/wit/sources.json -Destination $outputRoot
    $files | ForEach-Object { Get-FileHash -Algorithm SHA256 -LiteralPath $_ } |
        Format-Table -AutoSize | Out-String -Width 240 | Set-Content (Join-Path $outputRoot 'source-hashes.log')
    Write-Host "M28.7 local regression gate passed (ASan and quiescent performance reports are separate; not WASI 0.3.1 conformance). Reports: $outputRoot"
} finally { Pop-Location }
