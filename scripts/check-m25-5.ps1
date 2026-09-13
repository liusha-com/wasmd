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
$outputRoot = Join-Path $projectRoot "target/m25-5-acceptance"
New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null
function Invoke-Gate {
    param([string] $Program, [string[]] $Arguments, [string] $Name)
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
    $threadsChanges = & git -C $ThreadsSpecRoot status --porcelain
    if ($LASTEXITCODE -ne 0 -or $threadsChanges) { throw "Threads specification worktree must be clean" }
    $fixture = Join-Path $outputRoot "dwarf-trap.wasm"
    Invoke-Gate rustc @("--edition", "2021", "--target", "wasm32-wasip1", "--crate-type", "cdylib", "-C", "debuginfo=2", "-C", "opt-level=0", "-C", "panic=abort", "crates/wasmd/tests/fixtures/dwarf_trap.rs", "-o", $fixture) "rust-dwarf"
    $env:WASMD_DWARF_FIXTURE = $fixture
    Invoke-Gate cargo @("run", "-p", "wasmd-c-api-tools", "--locked", "-j", "1", "--", "check") "abi-check"
    Invoke-Gate cargo @("test", "--workspace", "--all-features", "--locked", "-j", "1") "workspace"
    Invoke-Gate cargo @("test", "-p", "wasmd", "-p", "wasmd-runtime", "-p", "wasmd-observability", "-p", "wasmd-c-api", "--no-default-features", "--locked", "-j", "1") "interpreter-only"
    Invoke-Gate cargo @("clippy", "--workspace", "--all-targets", "--all-features", "--locked", "-j", "1", "--", "-D", "warnings") "clippy"
    Invoke-Gate cargo @("clippy", "-p", "wasmd-c-api", "--all-targets", "--no-default-features", "--locked", "-j", "1", "--", "-D", "warnings") "interpreter-clippy"
    Invoke-Gate cargo @("doc", "-p", "wasmd-c-api", "--no-deps", "--all-features", "--locked", "-j", "1") "c-api-doc"
    Invoke-Gate cargo @("fmt", "--all", "--", "--check") "format"
    Invoke-Gate git @("diff", "--check") "diff-check"
    foreach ($mode in @("interpreter", "all")) {
        $features = if ($mode -eq "all") { "--all-features" } else { "--no-default-features" }
        for ($round = 1; $round -le $StressRounds; $round++) {
            Invoke-Gate cargo @("test", "-p", "wasmd-c-api", $features, "--locked", "-j", "1") "c-api-$mode-$round"
        }
        Invoke-Gate cargo @("build", "-p", "wasmd-c-api", $features, "--locked", "-j", "1") "build-$mode"
        Invoke-Gate powershell @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "scripts/check-c-api-linkage.ps1", "-OutputDirectory", "target/m25-5-acceptance/native-$mode") "native-$mode"
    }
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
    Write-Host "M25.5 local acceptance passed. Reports: $outputRoot"
} finally {
    $env:WASMD_DWARF_FIXTURE = $previousFixture
    Pop-Location
}
