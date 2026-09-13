param(
    [Parameter(Mandatory = $true)]
    [string]$Baseline,
    [string]$Candidate = "target/m11-benchmark.json",
    [double]$MaxRegressionPercent = 20.0,
    [string[]]$ExcludeMetrics = @()
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

function Resolve-BenchmarkPath([string]$Path) {
    if ([System.IO.Path]::IsPathRooted($Path)) { return $Path }
    return Join-Path $root $Path
}

$baselinePath = Resolve-BenchmarkPath $Baseline
$candidatePath = Resolve-BenchmarkPath $Candidate
if (-not (Test-Path -LiteralPath $baselinePath -PathType Leaf)) {
    throw "benchmark baseline not found: $baselinePath"
}
if (-not (Test-Path -LiteralPath $candidatePath -PathType Leaf)) {
    throw "benchmark candidate not found: $candidatePath"
}
if ($MaxRegressionPercent -lt 0) {
    throw "MaxRegressionPercent must not be negative"
}

$baselineData = Get-Content -LiteralPath $baselinePath -Raw | ConvertFrom-Json
$candidateData = Get-Content -LiteralPath $candidatePath -Raw | ConvertFrom-Json
$lowerIsBetter = @(
    "wat_compile_ns_per_op",
    "wasm_compile_ns_per_op",
    "cache_load_ns_per_op",
    "instantiate_ns_per_op",
    "invoke_ns_per_op",
    "async_dispatch_ns_per_op"
)
$failures = @()
$rows = @()
foreach ($metric in $lowerIsBetter) {
    if ($ExcludeMetrics -contains $metric) { continue }
    $baselineValue = [double]$baselineData.$metric
    $candidateValue = [double]$candidateData.$metric
    if ($baselineValue -le 0 -or $candidateValue -le 0) {
        $failures += "$metric must be present and positive in both reports"
        continue
    }
    $changePercent = (($candidateValue / $baselineValue) - 1.0) * 100.0
    $status = if ($changePercent -le $MaxRegressionPercent) { "PASS" } else { "FAIL" }
    $rows += [PSCustomObject]@{
        metric = $metric
        baseline = [Math]::Round($baselineValue, 2)
        candidate = [Math]::Round($candidateValue, 2)
        change_percent = [Math]::Round($changePercent, 2)
        status = $status
    }
    if ($status -eq "FAIL") {
        $failures += "$metric regressed by $([Math]::Round($changePercent, 2))%"
    }
}

$rows | Format-Table -AutoSize | Out-String | Write-Output
if ($failures.Count -gt 0) {
    throw "benchmark regression gate failed: $($failures -join '; ')"
}
Write-Output "Benchmark regression gate passed (maximum regression $MaxRegressionPercent%)."
