[CmdletBinding()]
param([ValidateRange(1, 1000)][int] $StressRounds = 20)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$outputRoot = Join-Path $projectRoot "target/m24-1-acceptance"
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
    $fixture = Join-Path $outputRoot "dwarf-trap.wasm"
    Invoke-Gate rustc @("--edition", "2021", "--target", "wasm32-wasip1", "--crate-type", "cdylib", "-C", "debuginfo=2", "-C", "opt-level=0", "-C", "panic=abort", "crates/wasmd/tests/fixtures/dwarf_trap.rs", "-o", $fixture) "rust-dwarf"
    $env:WASMD_DWARF_FIXTURE = $fixture
    Invoke-Gate cargo @("test", "--workspace", "--all-features", "--locked", "-j", "1") "workspace"
    Invoke-Gate cargo @("test", "-p", "wasmd", "-p", "wasmd-runtime", "--no-default-features", "--locked", "-j", "1") "interpreter-only"
    Invoke-Gate cargo @("clippy", "--workspace", "--all-targets", "--all-features", "--locked", "-j", "1", "--", "-D", "warnings") "clippy"
    Invoke-Gate cargo @("clippy", "-p", "wasmd", "-p", "wasmd-runtime", "--all-targets", "--no-default-features", "--locked", "-j", "1", "--", "-D", "warnings") "interpreter-clippy"
    Invoke-Gate cargo @("fmt", "--all", "--", "--check") "format"
    Invoke-Gate git @("diff", "--check") "diff-check"
    for ($round = 1; $round -le $StressRounds; $round++) {
        Invoke-Gate cargo @("test", "-p", "wasmd", "--all-features", "--test", "observers", "--locked", "-j", "1") "observers-$round"
    }
    Invoke-Gate cargo @("run", "-p", "wasmd", "--example", "observer", "--locked", "-j", "1") "example"
    $example = Get-Content -LiteralPath (Join-Path $outputRoot "example.log") -Raw
    if ($example -notmatch 'completed operations: 2' -or $example -notmatch 'attempted: 2, suppressed: 0, panicked: false') {
        throw "Unexpected observer example output"
    }
    Write-Host "M24.1 local acceptance passed. Reports: $outputRoot"
} finally {
    $env:WASMD_DWARF_FIXTURE = $previousFixture
    Pop-Location
}
