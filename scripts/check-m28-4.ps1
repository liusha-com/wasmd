[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string] $PythonExecutable,
    [Parameter(Mandatory = $true)][string] $WasiSpecRoot,
    [Parameter(Mandatory = $true)][string] $ComponentSpecRoot
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$PythonExecutable = (Get-Command $PythonExecutable -ErrorAction Stop).Source
$WasiSpecRoot = (Resolve-Path -LiteralPath $WasiSpecRoot).Path
$ComponentSpecRoot = (Resolve-Path -LiteralPath $ComponentSpecRoot).Path
$outputRoot = Join-Path $projectRoot ('target/m28-4-' + [guid]::NewGuid().ToString('N'))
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
    Invoke-Gate cargo @('test', '-p', 'wasmd', '--features', 'cranelift', '--test', 'component_annotations', '--locked', '-j', '1') 'annotations-both-backends'
    Invoke-Gate cargo @('test', '-p', 'wasmd-wit', '-p', 'wasmd-cli', '--test', 'annotations', '--locked', '-j', '1') 'annotations-wit-cli'
    Invoke-Gate cargo @('test', '-p', 'wasmd', '-p', 'wasmd-runtime', '-p', 'wasmd-cranelift', '-p', 'wasmd-component-binary', '-p', 'wasmd-component-validation', '-p', 'wasmd-wit', '-p', 'wasmd-canonical-abi', '-p', 'wasmd-wasi-02', '-p', 'wasmd-wasi-03', '-p', 'wasmd-cli', '-p', 'wasmd-spec-test', '--all-features', '--locked', '-j', '1') 'related-regression'
    Invoke-Gate cargo @('test', '-p', 'wasmd', '--no-default-features', '--test', 'component_annotations', '--locked', '-j', '1') 'annotations-interpreter-only'
    Invoke-Gate cargo @('clippy', '-p', 'wasmd', '-p', 'wasmd-cli', '-p', 'wasmd-wit', '--all-targets', '--all-features', '--locked', '-j', '1', '--', '-D', 'warnings') 'clippy'
    Invoke-Gate cargo @('clippy', '-p', 'wasmd', '--all-targets', '--no-default-features', '--locked', '-j', '1', '--', '-D', 'warnings') 'clippy-interpreter'
    Invoke-Gate cargo @('fmt', '--all', '--', '--check') 'format'
    Invoke-Gate git @('diff', '--check') 'diff-check'
    Invoke-Gate cargo @('build', '-p', 'wasmd-cli', '--locked', '-j', '1') 'build-cli'
    $runner = Join-Path $projectRoot 'target/debug/wasmd.exe'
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
    $files = @('Cargo.lock', 'scripts/check-m28-4.ps1', 'scripts/check-wasi-031-baseline.py', 'spec/wasi-031-upgrade.json',
        'crates/wasmd/src/component_runtime.rs', 'crates/wasmd/src/component_runtime/annotations.rs',
        'crates/wasmd/tests/component_annotations.rs', 'crates/wasmd-wit/src/lib.rs', 'crates/wasmd-wit/tests/annotations.rs', 'crates/wasmd-cli/src/main.rs', 'crates/wasmd-cli/tests/annotations.rs')
    $files | ForEach-Object { Get-FileHash -Algorithm SHA256 -LiteralPath $_ } |
        Format-Table -AutoSize | Out-String -Width 240 | Set-Content (Join-Path $outputRoot 'source-hashes.log')
    Write-Host "M28.4 local gate passed (not WASI 0.3.1 conformance). Reports: $outputRoot"
} finally { Pop-Location }
