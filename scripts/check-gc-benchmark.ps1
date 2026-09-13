[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string] $Directory,
    [ValidateRange(1, 20)][int] $Runs = 3,
    [ValidateRange(1, 1000)][int] $Samples = 30,
    [ValidateRange(128, 4096)][int] $Objects = 256
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$expected = @{}
$rows = @()
foreach ($run in 1..$Runs) {
    foreach ($backend in @("interpreter", "cranelift")) {
        $path = Join-Path $Directory "$backend-$run.json"
        $report = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json
        if ($report.schema_version -ne 1 -or $report.profile -ne "release" -or $report.backend -ne $backend -or
            $report.samples -ne $Samples -or $report.objects -ne $Objects -or $report.warmups -ne 3 -or $report.measurements.Count -ne 42) { throw "Invalid report metadata: $path" }
        $cells = @{}
        foreach ($cell in $report.measurements) {
            $key = "$($cell.workload)/$($cell.batch_objects)"
            $cellKey = "$key/$($cell.pooled)"
            if ($cells.ContainsKey($cellKey)) { throw "Duplicate cell: $path $cellKey" }
            $cells[$cellKey] = $true
            if ($cell.samples.Count -ne $Samples) { throw "Wrong sample count: $path $cellKey" }
            foreach ($sample in $cell.samples) {
                $work = $sample.work | ConvertTo-Json -Compress
                if ($expected.ContainsKey($key) -and $expected[$key] -cne $work) { throw "Logical work differs across samples/pools/backends/runs: $path $key" }
                $expected[$key] = $work
                if ($sample.work.final_live_objects -ne 0 -or $sample.work.final_live_bytes -ne 0) { throw "Cleanup leaked: $path $key" }
            }
            $rows += [pscustomobject]@{
                run = $run; backend = $backend; workload = $cell.workload; pooled = $cell.pooled; batch = $cell.batch_objects
                allocation_p50_us = $cell.allocation.p50_ns / 1000
                collection_p50_us = $cell.collection_wall.p50_ns / 1000
                step_p99_us = $(if ($null -eq $cell.step) { $null } else { $cell.step.p99_ns / 1000 })
                release_p99_us = $(if ($null -eq $cell.release) { $null } else { $cell.release.p99_ns / 1000 })
                full_p99_us = $(if ($null -eq $cell.full) { $null } else { $cell.full.p99_ns / 1000 })
                cleanup_p50_us = $cell.cleanup.p50_ns / 1000
                retained = $cell.samples[0].work.live_after_pass
                budget_too_small = $cell.samples[0].work.budget_too_small
            }
        }
        foreach ($workload in @("acyclic", "self-cycles", "rooted-cycles", "ring", "wide-arrays", "oversized-array", "host-drop")) {
            foreach ($batch in @(0, 16, 64)) {
                foreach ($pooled in @($false, $true)) {
                    if (-not $cells.ContainsKey("$workload/$batch/$pooled")) { throw "Missing matrix cell: $path $workload/$batch/$pooled" }
                }
            }
        }
    }
}
$rows | Export-Csv -LiteralPath (Join-Path $Directory "summary.csv") -NoTypeInformation -Encoding UTF8
Write-Host "Verified $($rows.Count) cells across $Runs runs; identical logical work across backends/pools; timing is observational only."
