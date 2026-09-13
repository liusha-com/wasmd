[CmdletBinding()]
param([string] $Directory = "target/m23-6-performance")
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$sourceRoot = if ([IO.Path]::IsPathRooted($Directory)) { $Directory } else { Join-Path $projectRoot $Directory }
$temporary = Join-Path $projectRoot ("target/diagnostics-checker-negative-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $temporary | Out-Null
foreach ($name in @("interpreter-1.json", "cranelift-1.json", "cli-1.json")) { Copy-Item -LiteralPath (Join-Path $sourceRoot $name) -Destination $temporary }
$checker = Join-Path $PSScriptRoot "check-diagnostics-benchmark.ps1"
& $checker -Directory $temporary -Runs 1
$original = Get-Content -LiteralPath (Join-Path $sourceRoot "interpreter-1.json") -Raw
$originalCli = Get-Content -LiteralPath (Join-Path $sourceRoot "cli-1.json") -Raw
foreach ($case in @("wrong-profile", "missing-cell", "duplicate-cell", "missing-sample", "changed-work", "wrong-percentile", "negative-time", "native-coverage", "cli-oversize", "cli-duplicate")) {
    $report = $original | ConvertFrom-Json
    $cli = $originalCli | ConvertFrom-Json
    switch ($case) {
        "wrong-profile" { $report.profile = "debug" }
        "missing-cell" { $report.measurements = @($report.measurements | Select-Object -Skip 1) }
        "duplicate-cell" { $report.measurements[1] = $report.measurements[0] }
        "missing-sample" { $report.measurements[0].elapsed_ns = @() }
        "changed-work" { $report.measurements[0].expected += 1 }
        "wrong-percentile" { $report.measurements[0].p50_ns += 100 }
        "negative-time" { $report.measurements[0].elapsed_ns[0] = -1 }
        "native-coverage" { $report.measurements[0].native_functions = 1 }
        "cli-oversize" { $cli.measurements[0].encoded_bytes = 65537 }
        "cli-duplicate" { $cli.measurements[1] = $cli.measurements[0] }
    }
    $report | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath (Join-Path $temporary "interpreter-1.json") -Encoding UTF8
    $cli | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath (Join-Path $temporary "cli-1.json") -Encoding UTF8
    $rejected = $false
    try { & $checker -Directory $temporary -Runs 1 } catch { $rejected = $true }
    if (-not $rejected) { throw "Checker accepted invalid report: $case" }
    Write-Host "$case rejected as expected"
}
Write-Host "Ten negative report checks passed; isolated fixtures retained at $temporary"
