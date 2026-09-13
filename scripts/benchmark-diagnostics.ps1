[CmdletBinding()]
param(
    [ValidateRange(1, 20)][int] $Runs = 3,
    [string] $OutputDirectory = "target/m23-6-performance"
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$outputRoot = if ([IO.Path]::IsPathRooted($OutputDirectory)) { [IO.Path]::GetFullPath($OutputDirectory) } else { [IO.Path]::GetFullPath((Join-Path $projectRoot $OutputDirectory)) }
New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null
function Invoke-Logged {
    param([string] $Program, [string[]] $Arguments, [string] $Name)
    $log = Join-Path $outputRoot "$Name.log"
    $previousPreference = $ErrorActionPreference
    try { $ErrorActionPreference = "Continue"; & $Program @Arguments *> $log; $code = $LASTEXITCODE }
    finally { $ErrorActionPreference = $previousPreference }
    if ($code -ne 0) { Get-Content -LiteralPath $log -Tail 30 | Write-Host; throw "$Name failed (exit $code)" }
    Write-Host "$Name passed"
}
$previousFixture = $env:WASMD_DWARF_FIXTURE
$previousOutput = $env:WASMD_DIAGNOSTICS_BENCH_OUTPUT
Push-Location $projectRoot
try {
    $fixture = Join-Path $outputRoot "dwarf-trap.wasm"
    Invoke-Logged rustc @("--edition", "2021", "--target", "wasm32-wasip1", "--crate-type", "cdylib", "-C", "debuginfo=2", "-C", "opt-level=0", "-C", "panic=abort", "crates/wasmd/tests/fixtures/dwarf_trap.rs", "-o", $fixture) "rust-fixture"
    $env:WASMD_DWARF_FIXTURE = $fixture
    Invoke-Logged cargo @("build", "--release", "-p", "wasmd-bench", "--bin", "wasmd-diagnostics-bench", "--features", "cranelift", "--locked", "-j", "1") "release-bench"
    Invoke-Logged cargo @("build", "--release", "-p", "wasmd-cli", "--locked", "-j", "1") "release-cli"
    Invoke-Logged cargo @("test", "--release", "-p", "wasmd-cli", "--bin", "wasmd", "--no-run", "--message-format=json", "--locked", "-j", "1") "release-cli-test"
    $artifacts = @(Get-Content -LiteralPath (Join-Path $outputRoot "release-cli-test.log") | Where-Object { $_.StartsWith('{') } | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.reason -eq "compiler-artifact" -and $_.target.name -eq "wasmd" -and $_.profile.test -and $_.executable })
    if ($artifacts.Count -ne 1) { throw "Expected one exact CLI test executable from Cargo" }
    $cliTest = $artifacts[0].executable
    $suffix = if ($env:OS -eq "Windows_NT") { ".exe" } else { "" }
    $runner = Join-Path $projectRoot "target/release/wasmd-diagnostics-bench$suffix"
    $cli = Join-Path $projectRoot "target/release/wasmd$suffix"
    $paths = @(& rg --files crates -g '*.rs' -g 'Cargo.toml') + @("Cargo.toml", "Cargo.lock", "scripts/benchmark-diagnostics.ps1", "scripts/check-diagnostics-benchmark.ps1")
    $sources = @($paths | Sort-Object | ForEach-Object { [pscustomobject]@{ path = $_; sha256 = (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant() } })
    $processor = if ($env:OS -eq "Windows_NT") { (Get-CimInstance Win32_Processor | Select-Object -ExpandProperty Name) -join "; " } else { "unavailable" }
    [pscustomobject]@{
        captured_utc = [DateTime]::UtcNow.ToString("o"); cpu = $processor; runs = $Runs; samples = 30; iterations = 100
        rustc = (& rustc -vV) -join "`n"; git_head = (& git rev-parse HEAD); git_status = (& git status --porcelain) -join "`n"
        fixture_sha256 = (Get-FileHash -LiteralPath $fixture -Algorithm SHA256).Hash.ToLowerInvariant()
        binaries = @($runner, $cli, $cliTest) | ForEach-Object { [pscustomobject]@{ name = [IO.Path]::GetFileName($_); bytes = (Get-Item -LiteralPath $_).Length; sha256 = (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant() } }
        sources = $sources
    } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $outputRoot "provenance.json") -Encoding UTF8
    foreach ($run in 1..$Runs) {
        $backends = if ($run % 2 -eq 1) { @("interpreter", "cranelift") } else { @("cranelift", "interpreter") }
        foreach ($backend in $backends) {
            Invoke-Logged $runner @((Join-Path $outputRoot "$backend-$run.json"), $fixture, "30", "100", $backend) "$backend-$run"
        }
        $env:WASMD_DIAGNOSTICS_BENCH_OUTPUT = Join-Path $outputRoot "cli-$run.json"
        Invoke-Logged $cliTest @("diagnostics::tests::diagnostic_encoding_cost_evidence", "--exact", "--ignored") "cli-$run"
    }
    & (Join-Path $PSScriptRoot "check-diagnostics-benchmark.ps1") -Directory $outputRoot -Runs $Runs
    foreach ($source in $sources) {
        if ((Get-FileHash -LiteralPath $source.path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $source.sha256) { throw "Source changed during measurement: $($source.path)" }
    }
    Write-Host "Diagnostic cost evidence verified (observational, no timing thresholds): $outputRoot"
} finally { $env:WASMD_DWARF_FIXTURE = $previousFixture; $env:WASMD_DIAGNOSTICS_BENCH_OUTPUT = $previousOutput; Pop-Location }
