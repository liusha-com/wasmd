[CmdletBinding()]
param([Parameter(Mandatory)][string] $EvidenceDirectory)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$checker = Join-Path $PSScriptRoot "check-observer-benchmark.ps1"
$scratch = Join-Path ([IO.Path]::GetTempPath()) ("wasmd-observer-checker-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $scratch | Out-Null
$baseline = Get-Content -LiteralPath (Join-Path $EvidenceDirectory "interpreter-1.json") -Raw
Copy-Item -LiteralPath (Join-Path $EvidenceDirectory "cranelift-1.json") -Destination (Join-Path $scratch "cranelift-1.json")
$mutations = @(
    { param($r) $r.measurements[0].p50_ns = -1 },
    { param($r) $r.measurements[0].elapsed_ns[0] = -1 },
    { param($r) $r.measurements[0].elapsed_ns = @(1) },
    { param($r) $r.measurements[0].attempted = 1 },
    { param($r) $r.measurements[0].mode = "unknown" },
    { param($r) $r.measurements[1] = $r.measurements[0] },
    { param($r) $r.measurements[0].iterations = 2 },
    { param($r) $r.measurements[0].native_functions = 1 },
    { param($r) $r.profile = "debug" },
    { param($r) $r.measurements[0].p50_ns = "12" }
)
try {
    foreach ($mutate in $mutations) {
        $report = $baseline | ConvertFrom-Json
        & $mutate $report
        $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $scratch "interpreter-1.json") -Encoding UTF8
        $rejected = $false
        try { & $checker -Directory $scratch -Runs 1 } catch { $rejected = $true }
        if (-not $rejected) { throw "Malformed benchmark accepted" }
    }
    $baseline | Set-Content -LiteralPath (Join-Path $scratch "interpreter-1.json") -Encoding UTF8
    & $checker -Directory $scratch -Runs 1
    Write-Host "Observer checker: 10 negative cases and valid evidence passed"
} finally {
    # Delete only exact generated files, never recurse over a computed parent path.
    foreach ($name in @("interpreter-1.json", "cranelift-1.json", "summary.csv")) {
        $file = Join-Path $scratch $name
        if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
    }
    Remove-Item -LiteralPath $scratch
}
