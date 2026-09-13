[CmdletBinding()]
param([Parameter(Mandatory = $true)][string] $Directory, [ValidateRange(1, 20)][int] $Runs = 3)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$matrix = @{}
foreach ($mode in @("default", "locations", "capture-0", "capture-8", "capture-128")) {
    $matrix["ok/$mode"] = 9998; $matrix["trap/$mode"] = 9936
}
foreach ($mode in @("default", "locations")) { $matrix["compile-drop/$mode"] = 33; $matrix["cache-load-drop/$mode"] = 33 }
$matrix["live-snapshot-drop/capture-0"] = 0; $matrix["live-snapshot-drop/capture-8"] = 8; $matrix["live-snapshot-drop/capture-128"] = 33
$matrix["dwarf-parse-drop/rust"] = -1; $matrix["name-parse-drop/chain"] = 32; $matrix["source-lookup/rust"] = 9
$rows = @(); $work = @{}
function Quantiles {
    param($Cell)
    if ($Cell.elapsed_ns.Count -ne 30 -or $Cell.iterations -lt 1) { throw "Invalid sample count/iterations" }
    foreach ($time in $Cell.elapsed_ns) {
        $n = [double]$time
        if ([double]::IsNaN($n) -or [double]::IsInfinity($n) -or $n -lt 0 -or $n -ne [Math]::Floor($n)) { throw "Invalid nanoseconds" }
    }
    $times = @($Cell.elapsed_ns | Sort-Object { [double]$_ })
    return @(([double]$times[14] / $Cell.iterations), ([double]$times[28] / $Cell.iterations), ([double]$times[29] / $Cell.iterations))
}
foreach ($run in 1..$Runs) {
    foreach ($backend in @("interpreter", "cranelift")) {
        $report = Get-Content -LiteralPath (Join-Path $Directory "$backend-$run.json") -Raw | ConvertFrom-Json
        if ($report.schema_version -ne 1 -or $report.profile -ne "release" -or $report.backend -ne $backend -or $report.samples -ne 30 -or $report.iterations -ne 100 -or $report.warmups -ne 3 -or $report.workload_depth -ne 32 -or $report.measurements.Count -ne 20) { throw "Invalid report metadata" }
        $seen = @{}
        foreach ($cell in $report.measurements) {
            $key = "$($cell.phase)/$($cell.mode)"
            if (-not $matrix.ContainsKey($key) -or $seen.ContainsKey($key)) { throw "Unknown/duplicate cell $key" }
            $seen[$key] = $true
            if (($matrix[$key] -ne -1 -and $cell.expected -ne $matrix[$key]) -or ($matrix[$key] -eq -1 -and $cell.expected -le 0)) { throw "Wrong logical work $key" }
            if ($work.ContainsKey($key) -and $work[$key] -ne $cell.expected) { throw "Work differs across backends/runs $key" }
            $work[$key] = $cell.expected
            $iterations = if ($cell.phase -in @("compile-drop", "cache-load-drop", "dwarf-parse-drop")) { 1 } else { 100 }
            if ($cell.iterations -ne $iterations) { throw "Wrong iterations $key" }
            if ($cell.mode -eq "default" -and $cell.location_bytes -ne 0) { throw "Disabled locations retained storage" }
            if ($cell.phase -in @("compile-drop", "cache-load-drop", "ok", "trap")) {
                if ($cell.mode -ne "default" -and $cell.location_bytes -le 0) { throw "Missing location accounting" }
                if (($backend -eq "interpreter" -and $cell.native_functions -ne 0) -or ($backend -eq "cranelift" -and $cell.native_functions -lt 1)) { throw "Wrong backend coverage" }
            }
            $q = Quantiles $cell
            foreach ($index in 0..2) { $reported = [double]@($cell.p50_ns, $cell.p95_ns, $cell.p99_ns)[$index]; if ([double]::IsNaN($reported) -or [double]::IsInfinity($reported) -or [Math]::Abs($reported - $q[$index]) -gt 0.000001) { throw "Percentile mismatch $key" } }
            $rows += [pscustomobject]@{ run=$run; backend=$backend; phase=$cell.phase; mode=$cell.mode; p50_ns=$q[0]; p95_ns=$q[1]; p99_ns=$q[2]; logical_bytes=$cell.location_bytes }
        }
    }
    $report = Get-Content -LiteralPath (Join-Path $Directory "cli-$run.json") -Raw | ConvertFrom-Json
    if ($report.schema_version -ne 1 -or $report.profile -ne "release" -or $report.samples -ne 30 -or $report.warmups -ne 3 -or $report.measurements.Count -ne 12) { throw "Invalid CLI report" }
    $seen = @{}
    foreach ($cell in $report.measurements) {
        $key = "$($cell.phase)/$($cell.frames)/$($cell.names)"
        if ($cell.phase -notin @("json", "dump") -or $cell.frames -notin @(0, 8, 128) -or $cell.names -isnot [bool] -or $seen.ContainsKey($key) -or $cell.iterations -ne 100 -or $cell.encoded_bytes -le 0 -or $cell.encoded_bytes -gt 65536) { throw "Invalid CLI cell $key" }
        $seen[$key] = $true
        if ($work.ContainsKey($key) -and $work[$key] -ne $cell.encoded_bytes) { throw "CLI encoding size differs across runs" }
        $work[$key] = $cell.encoded_bytes
        $q = Quantiles $cell
        $rows += [pscustomobject]@{ run=$run; backend="cli"; phase=$cell.phase; mode="$($cell.frames)/$($cell.names)"; p50_ns=$q[0]; p95_ns=$q[1]; p99_ns=$q[2]; logical_bytes=$cell.encoded_bytes }
    }
    foreach ($count in @(0, 8, 128)) {
        if ($work["dump/$count/False"] -ne $work["dump/$count/True"]) { throw "Dump output size must not depend on private labels" }
    }
}
$rows | Export-Csv -LiteralPath (Join-Path $Directory "summary.csv") -NoTypeInformation -Encoding UTF8
Write-Host "Verified $($rows.Count) diagnostic cells; semantic/size and raw percentile contracts passed; no timing threshold."
