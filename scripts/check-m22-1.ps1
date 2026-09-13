[CmdletBinding()]
param(
    [string] $CoreSpecRoot = "D:\code\spec",
    [string] $ThreadsSpecRoot,
    [ValidateRange(1, 1000)][int] $StressRounds = 20,
    [ValidateSet("M22.1", "M22.2", "M22.3", "M22.5")][string] $Checkpoint = "M22.1"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
if (-not $ThreadsSpecRoot) { $ThreadsSpecRoot = Join-Path $projectRoot "target/threads-spec" }
$outputName = "target/" + $Checkpoint.ToLower().Replace('.', '-') + "-acceptance"
$outputRoot = Join-Path $projectRoot $outputName
New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null

function Invoke-Gate {
    param([string] $Program, [string[]] $Arguments, [string] $Name)
    $Log = Join-Path $outputRoot "$Name.log"
    Get-Command $Program -ErrorAction Stop | Out-Null
    $previousPreference = $ErrorActionPreference
    try {
        # PowerShell 5.1 represents ordinary Cargo stderr progress as ErrorRecords.
        $ErrorActionPreference = "Continue"
        & $Program @Arguments *> $Log
        $gateExit = $LASTEXITCODE
    }
    finally { $ErrorActionPreference = $previousPreference }
    if ($gateExit -ne 0) {
        Get-Content -LiteralPath $Log -Tail 40 | Write-Host
        throw "$Name failed (exit $gateExit): $Log"
    }
    Write-Host "$Name passed"
}

Push-Location $projectRoot
try {
    # Read-only baseline checks; never fetch/reset existing specifications or run remote CI.
    & (Join-Path $PSScriptRoot "check-spec.ps1") -SpecRoot $CoreSpecRoot
    if (-not (Test-Path -LiteralPath (Join-Path $ThreadsSpecRoot "test/core/threads"))) {
        throw "Pinned Threads checkout missing; prepare it with check-m21-5.ps1 -Fetch first."
    }
    Invoke-Gate cargo @("test", "--workspace", "--all-features", "--locked", "-j", "1") "workspace"
    Invoke-Gate cargo @("test", "-p", "wasmd", "-p", "wasmd-runtime", "--no-default-features", "--locked", "-j", "1") "interpreter-only"
    Invoke-Gate cargo @("clippy", "--workspace", "--all-targets", "--all-features", "--locked", "-j", "1", "--", "-D", "warnings") "clippy"
    Invoke-Gate cargo @("clippy", "-p", "wasmd", "-p", "wasmd-runtime", "--all-targets", "--no-default-features", "--locked", "-j", "1", "--", "-D", "warnings") "interpreter-clippy"
    Invoke-Gate cargo @("fmt", "--all", "--", "--check") "format"
    Invoke-Gate git @("diff", "--check") "diff-check"
    Invoke-Gate cargo @("run", "-p", "wasmd", "--no-default-features", "--example", "gc_telemetry", "--locked", "-j", "1") "example"
    if ($Checkpoint -in @("M22.3", "M22.5")) {
        Invoke-Gate cargo @("run", "-p", "wasmd", "--no-default-features", "--example", "gc_steps", "--locked", "-j", "1") "step-example"
    }
    for ($round = 1; $round -le $StressRounds; $round++) {
        Invoke-Gate cargo @("test", "-p", "wasmd", "--all-features", "--test", "gc_policy", "--locked", "-j", "1") "gc-stress-$round"
        if ($Checkpoint -ne "M22.1") {
            Invoke-Gate cargo @("test", "-p", "wasmd", "--all-features", "--test", "gc_roots", "--locked", "-j", "1") "roots-stress-$round"
            Invoke-Gate cargo @("test", "-p", "wasmd-runtime", "gc::graph_tests", "--locked", "-j", "1") "graph-stress-$round"
        }
        if ($Checkpoint -in @("M22.3", "M22.5")) {
            Invoke-Gate cargo @("test", "-p", "wasmd", "--all-features", "--test", "gc_steps", "--locked", "-j", "1") "steps-stress-$round"
            Invoke-Gate cargo @("test", "-p", "wasmd-runtime", "gc::step_tests", "--locked", "-j", "1") "step-graph-stress-$round"
        }
    }
    Invoke-Gate cargo @("build", "-p", "wasmd-spec-test", "--features", "cranelift", "--bin", "wasmd-spec-test", "--locked", "-j", "1") "build-runner"
    $runner = Join-Path $projectRoot "target/debug/wasmd-spec-test.exe"
    if (-not (Test-Path -LiteralPath $runner)) { $runner = Join-Path $projectRoot "target/debug/wasmd-spec-test" }
    foreach ($backend in @("interpreter", "cranelift")) {
        foreach ($profile in @("core", "threads")) {
            $suite = if ($profile -eq "core") { Join-Path $CoreSpecRoot "test/core" } else { Join-Path $ThreadsSpecRoot "test/core/threads" }
            $report = Join-Path $outputRoot "$profile-$backend.md"
            Invoke-Gate $runner @($suite, $report, $backend, $profile) "$profile-$backend"
            $contents = Get-Content -LiteralPath $report -Raw
            $expected = if ($profile -eq "core") { 65294 } else { 551 }
            if ($contents -notmatch "(?m)^- Passed directives: $expected\r?`$" -or
                $contents -notmatch '(?m)^- Failed directives: 0\r?$' -or
                $contents -notmatch '(?m)^- Disputed directives: 0\r?$' -or
                $contents -notmatch '(?m)^- Deferred directives: 0\r?$' -or
                $contents -notmatch '(?m)^- Skipped directives: 0\r?$') {
                throw "Unexpected conformance totals: $report"
            }
        }
    }
    Write-Host "$Checkpoint full local acceptance passed; GC stress rounds=$StressRounds. Logs: $outputRoot"
}
finally { Pop-Location }
