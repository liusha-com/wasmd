[CmdletBinding()]
param([string] $Directory = "target/m22-4-benchmark")
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$sourceRoot = if ([IO.Path]::IsPathRooted($Directory)) { $Directory } else { Join-Path $projectRoot $Directory }
$temporary = Join-Path $projectRoot ("target/gc-checker-negative-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $temporary | Out-Null
$original = Get-Content -LiteralPath (Join-Path $sourceRoot "interpreter-1.json") -Raw
$baseline = $original | ConvertFrom-Json
Copy-Item -LiteralPath (Join-Path $sourceRoot "cranelift-1.json") -Destination $temporary
foreach ($case in @("wrong-profile", "missing-cell", "duplicate-cell", "missing-sample", "changed-work", "leaked-charge")) {
    $report = $original | ConvertFrom-Json
    switch ($case) {
        "wrong-profile" { $report.profile = "debug" }
        "missing-cell" { $report.measurements = @($report.measurements | Select-Object -Skip 1) }
        "duplicate-cell" { $report.measurements[1] = $report.measurements[0] }
        "missing-sample" { $report.measurements[0].samples = @() }
        "changed-work" { $report.measurements[0].samples[0].work.allocated += 1 }
        "leaked-charge" { $report.measurements[0].samples[0].work.final_live_bytes = 1 }
    }
    $report | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath (Join-Path $temporary "interpreter-1.json") -Encoding UTF8
    $rejected = $false
    try {
        & (Join-Path $PSScriptRoot "check-gc-benchmark.ps1") -Directory $temporary -Runs 1 -Samples $baseline.samples -Objects $baseline.objects
    } catch { $rejected = $true }
    if (-not $rejected) { throw "Checker accepted invalid report: $case" }
    Write-Host "$case rejected as expected"
}
Write-Host "Six negative report checks passed. Isolated fixtures retained at $temporary"
