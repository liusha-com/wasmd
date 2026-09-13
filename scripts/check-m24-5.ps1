[CmdletBinding()]
param(
    [string] $CoreSpecRoot = "D:\code\spec",
    [string] $ThreadsSpecRoot,
    [ValidateRange(1, 1000)][int] $StressRounds = 20
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
if (-not $ThreadsSpecRoot) { $ThreadsSpecRoot = Join-Path $projectRoot "target/threads-spec" }
$outputRoot = Join-Path $projectRoot "target/m24-5-acceptance"
New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null

function Invoke-Gate {
    param([string] $Program, [string[]] $Arguments, [string] $Name)
    Get-Command $Program -ErrorAction Stop | Out-Null
    $log = Join-Path $outputRoot "$Name.log"
    $previousPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = "Continue"
        & $Program @Arguments *> $log
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = $previousPreference }
    if ($code -ne 0) {
        Get-Content -LiteralPath $log -Tail 40 | Write-Host
        throw "$Name failed (exit $code)"
    }
    Write-Host "$Name passed"
}

$previousFixture = $env:WASMD_DWARF_FIXTURE
Push-Location $projectRoot
try {
    & (Join-Path $PSScriptRoot "check-spec.ps1") -SpecRoot $CoreSpecRoot
    $revision = & git -C $ThreadsSpecRoot rev-parse HEAD
    if ($LASTEXITCODE -ne 0 -or $revision -ne "cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0") { throw "Pinned Threads revision mismatch" }
    $fixture = Join-Path $outputRoot "dwarf-trap.wasm"
    Invoke-Gate rustc @("--edition", "2021", "--target", "wasm32-wasip1", "--crate-type", "cdylib", "-C", "debuginfo=2", "-C", "opt-level=0", "-C", "panic=abort", "crates/wasmd/tests/fixtures/dwarf_trap.rs", "-o", $fixture) "rust-dwarf"
    $env:WASMD_DWARF_FIXTURE = $fixture
    Invoke-Gate cargo @("test", "--workspace", "--all-features", "--locked", "-j", "1") "workspace"
    Invoke-Gate cargo @("test", "-p", "wasmd", "-p", "wasmd-runtime", "-p", "wasmd-observability", "--no-default-features", "--locked", "-j", "1") "interpreter-only"
    Invoke-Gate cargo @("clippy", "--workspace", "--all-targets", "--all-features", "--locked", "-j", "1", "--", "-D", "warnings") "clippy"
    Invoke-Gate cargo @("clippy", "-p", "wasmd", "-p", "wasmd-runtime", "-p", "wasmd-observability", "--all-targets", "--no-default-features", "--locked", "-j", "1", "--", "-D", "warnings") "interpreter-clippy"
    foreach ($feature in @("tracing", "opentelemetry")) {
        Invoke-Gate cargo @("test", "-p", "wasmd-observability", "--no-default-features", "--features", $feature, "--locked", "-j", "1") "adapter-$feature"
        Invoke-Gate cargo @("clippy", "-p", "wasmd-observability", "--all-targets", "--no-default-features", "--features", $feature, "--locked", "-j", "1", "--", "-D", "warnings") "adapter-$feature-clippy"
    }
    Invoke-Gate cargo @("tree", "-p", "wasmd-observability", "--no-default-features", "-e", "normal", "--locked") "adapter-default-tree"
    $tree = Get-Content -LiteralPath (Join-Path $outputRoot "adapter-default-tree.log") -Raw
    if ($tree -match 'tracing|opentelemetry') { throw "Optional export dependency leaked into default normal graph" }
    Invoke-Gate cargo @("doc", "-p", "wasmd-observability", "--no-deps", "--all-features", "--locked", "-j", "1") "adapter-doc"
    Invoke-Gate cargo @("fmt", "--all", "--", "--check") "format"
    Invoke-Gate git @("diff", "--check") "diff-check"
    for ($round = 1; $round -le $StressRounds; $round++) {
        Invoke-Gate cargo @("test", "-p", "wasmd", "--all-features", "--test", "observers", "--test", "execution_observers", "--test", "backtraces", "--test", "resource_observers", "--test", "gc_steps", "--test", "gc_policy", "--test", "instance_pool", "--locked", "-j", "1") "execution-$round"
        Invoke-Gate cargo @("test", "-p", "wasmd-observability", "--all-features", "--locked", "-j", "1") "adapter-stress-$round"
        Invoke-Gate cargo @("test", "-p", "wasmd-cli", "--test", "metrics", "--locked", "-j", "1") "cli-metrics-$round"
        Invoke-Gate cargo @("test", "-p", "wasmd-runtime", "observer_tests", "--locked", "-j", "1") "gc-locks-$round"
    }
    Invoke-Gate cargo @("run", "-p", "wasmd-observability", "--all-features", "--example", "metrics", "--locked", "-j", "1") "example"
    $example = Get-Content -LiteralPath (Join-Path $outputRoot "example.log") -Raw
    if ($example -notmatch 'calls=1 samples=1 suppressed=0 dropped=0') { throw "Unexpected metrics example output" }
    Invoke-Gate cargo @("run", "-p", "wasmd-observability", "--example", "metrics_windows", "--locked", "-j", "1") "windows-example"
    $windowsExample = Get-Content -LiteralPath (Join-Path $outputRoot "windows-example.log") -Raw
    if ($windowsExample -notmatch 'window=0 calls=1 suppressed=1' -or $windowsExample -notmatch 'window=1 calls=1 suppressed=1') { throw "Unexpected collection windows output" }
    Invoke-Gate cargo @("build", "-p", "wasmd-spec-test", "--features", "cranelift", "--bin", "wasmd-spec-test", "--locked", "-j", "1") "build-runner"
    $runner = Join-Path $projectRoot "target/debug/wasmd-spec-test.exe"
    foreach ($backend in @("interpreter", "cranelift")) {
        foreach ($profile in @("core", "threads")) {
            $suite = if ($profile -eq "core") { Join-Path $CoreSpecRoot "test/core" } else { Join-Path $ThreadsSpecRoot "test/core/threads" }
            $report = Join-Path $outputRoot "$profile-$backend.md"
            Invoke-Gate $runner @($suite, $report, $backend, $profile) "$profile-$backend"
            $reportText = Get-Content -LiteralPath $report -Raw
            $expected = if ($profile -eq "core") { 65294 } else { 551 }
            if ($reportText -notmatch "(?m)^- Passed directives: $expected\r?`$" -or
                $reportText -notmatch '(?m)^- Failed directives: 0\r?$' -or $reportText -notmatch '(?m)^- Disputed directives: 0\r?$' -or
                $reportText -notmatch '(?m)^- Deferred directives: 0\r?$' -or $reportText -notmatch '(?m)^- Skipped directives: 0\r?$') { throw "Conformance totals changed: $report" }
        }
    }
    & (Join-Path $PSScriptRoot "benchmark-observer.ps1")
    & (Join-Path $PSScriptRoot "test-observer-benchmark-checker.ps1") -EvidenceDirectory (Join-Path $projectRoot "target/m24-5-performance")
    Write-Host "M24.5 local acceptance passed. Reports: $outputRoot"
} finally {
    $env:WASMD_DWARF_FIXTURE = $previousFixture
    Pop-Location
}
