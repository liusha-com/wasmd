[CmdletBinding()]
param([Parameter(Mandatory)][string] $Directory, [ValidateRange(1,20)][int] $Runs = 3)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
function Number($Value) {
    if ($Value -isnot [ValueType] -or $Value -is [bool]) { throw "Expected numeric value" }
    $n = [double]$Value
    if ([double]::IsNaN($n) -or [double]::IsInfinity($n) -or $n -lt 0 -or $n -gt 9007199254740991) { throw "Invalid measurement" }
    return $n
}
$rows = @()
foreach ($run in 1..$Runs) {
    foreach ($backend in @("interpreter", "cranelift")) {
        $report = Get-Content -LiteralPath (Join-Path $Directory "$backend-$run.json") -Raw | ConvertFrom-Json
        if ($report.schema -ne "wasmd.observer-cost.v1" -or $report.profile -ne "release" -or $report.backend -ne $backend -or $report.samples -ne 30 -or $report.iterations -ne 100 -or $report.warmups -ne 3) { throw "Unexpected benchmark metadata" }
        if (@($report.measurements).Count -ne 30) { throw "Expected 30 cells" }
        $seen = @{}
        foreach ($cell in $report.measurements) {
            $key = "$($cell.phase)/$($cell.mode)"
            if ($seen.ContainsKey($key)) { throw "Duplicate cell $key" }; $seen[$key] = $true
            $runtimePhase = $cell.phase -in @("compile", "instantiate", "call", "host", "trap", "gc", "pool")
            if (($runtimePhase -and $cell.mode -notin @("off", "noop", "zero", "metrics")) -or
                (-not $runtimePhase -and ($cell.phase -notin @("snapshot", "visit") -or $cell.mode -ne "metrics"))) { throw "Unexpected cell $key" }
            $iterations = if ($cell.phase -eq "compile") { 1 } else { 100 }
            if ($cell.iterations -ne $iterations -or @($cell.elapsed_ns).Count -ne 30) { throw "Invalid samples/iterations" }
            $sorted = @($cell.elapsed_ns | ForEach-Object { $n = Number $_; if ($n -ne [math]::Floor($n)) { throw "Fractional raw time" }; $n } | Sort-Object)
            foreach ($p in @(50,95,99)) {
                $expected = $sorted[[int][math]::Ceiling(30 * $p / 100) - 1] / $iterations
                $actual = Number $cell."p${p}_ns"
                if ([math]::Abs($expected - $actual) -gt 0.00001) { throw "Percentile mismatch $key" }
            }
            $events = 33 * $iterations * $(if ($cell.phase -in @("host", "trap")) { 2 } else { 1 })
            $attempted = if ($runtimePhase -and $cell.mode -in @("noop", "metrics")) { $events } else { 0 }
            $suppressed = if ($runtimePhase -and $cell.mode -eq "zero") { $events } else { 0 }
            $delivered = if ($runtimePhase -and $cell.mode -eq "metrics") { $events } else { 0 }
            if ((Number $cell.attempted) -ne $attempted -or (Number $cell.suppressed) -ne $suppressed -or
                (Number $cell.delivered) -ne $delivered -or (Number $cell.dropped) -ne 0) { throw "Observer delivery contract mismatch $key" }
            $native = Number $cell.native_functions
            if ($native -ne [math]::Floor($native) -or $native -gt 2 -or ($backend -eq "interpreter" -and $native -ne 0)) { throw "Invalid backend coverage" }
            $rows += [pscustomobject]@{ run=$run; backend=$backend; phase=$cell.phase; mode=$cell.mode; p50_ns=$cell.p50_ns; p95_ns=$cell.p95_ns; p99_ns=$cell.p99_ns; native_functions=$native }
        }
    }
}
$rows | Export-Csv -NoTypeInformation -Encoding UTF8 -LiteralPath (Join-Path $Directory "summary.csv")
Write-Host "Observer evidence passed: $($rows.Count) cells; no timing thresholds"
