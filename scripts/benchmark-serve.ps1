[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string] $Module,
    [string] $Wasmd = '',
    [string] $Report = '',
    [ValidateRange(1, 10000)][int] $Iterations = 20,
    [int[]] $Workers = @(1, 4),
    [string] $RequestPath = '/',
    [string] $BuildLabel = 'unspecified (see executable hash)'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (-not $Wasmd) { $Wasmd = Join-Path $PSScriptRoot '../target/release/wasmd.exe' }
if (-not $Report) { $Report = Join-Path $PSScriptRoot '../target/m20-5-http.json' }
$modulePath = (Resolve-Path -LiteralPath $Module).Path
$wasmdPath = (Resolve-Path -LiteralPath $Wasmd).Path
$targetRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../target')).Path
$runRoot = Join-Path $targetRoot ('m20-5-http-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $runRoot | Out-Null

# Asynchronous timings are measured within each task, not when PowerShell collects its result.
Add-Type -AssemblyName System.Net.Http
if (-not ('WasmdHttpSample' -as [type])) {
    Add-Type -ReferencedAssemblies System.Net.Http -TypeDefinition @'
using System;
using System.Diagnostics;
using System.Net.Http;
using System.Security.Cryptography;
using System.Threading.Tasks;
public sealed class WasmdHttpSample {
    public double Milliseconds;
    public int Status;
    public int Bytes;
    public string Digest;
    public static async Task<WasmdHttpSample> Fetch(HttpClient client, string url) {
        var clock = Stopwatch.StartNew();
        using (var response = await client.GetAsync(url).ConfigureAwait(false)) {
            var bytes = await response.Content.ReadAsByteArrayAsync().ConfigureAwait(false);
            clock.Stop();
            using (var hash = SHA256.Create()) {
                return new WasmdHttpSample { Milliseconds = clock.Elapsed.TotalMilliseconds,
                    Status = (int)response.StatusCode, Bytes = bytes.Length,
                    Digest = BitConverter.ToString(hash.ComputeHash(bytes)).Replace("-", "").ToLowerInvariant() };
            }
        }
    }
}
'@
}

function Get-Percentile($Samples, [double] $Percent) {
    $ordered = @($Samples | Sort-Object Milliseconds)
    $index = [Math]::Max(0, [int][Math]::Ceiling($ordered.Count * $Percent) - 1)
    return $ordered[$index].Milliseconds
}

$results = @()
$expectedDigest = $null
foreach ($count in $Workers) {
    if ($count -lt 1 -or $count -gt 256) { throw 'Workers must be within 1..256' }
    foreach ($mode in @('fresh', 'pool', 'snapshot')) {
        $prefix = Join-Path $runRoot "$mode-$count"
        $errorLog = "$prefix.stderr.log"
        $data = "$prefix-data"
        $arguments = @('run', ('"' + $modulePath + '"'), '-p', '127.0.0.1:0:8080',
            '-v', ('"' + $data + ':/data"'), '--lifecycle', $mode, '--workers', $count,
            '--queue-capacity', 1024, '--lifecycle-metrics', 'on',
            '--fuel', 2000000000, '--timeout-ms', 180000)
        if ($mode -ne 'fresh') {
            $arguments += @('--pool-max-bytes', ([long]$count * 1GB).ToString())
        }
        $process = Start-Process -FilePath $wasmdPath -ArgumentList $arguments -PassThru -WindowStyle Hidden `
            -RedirectStandardOutput "$prefix.stdout.log" -RedirectStandardError $errorLog
        $handler = New-Object System.Net.Http.HttpClientHandler
        $handler.UseProxy = $false
        $client = New-Object System.Net.Http.HttpClient($handler)
        $client.Timeout = [TimeSpan]::FromSeconds(190)
        try {
            $ready = $null
            $startup = [Diagnostics.Stopwatch]::StartNew()
            while ($startup.Elapsed.TotalSeconds -lt 60) {
                if ($process.HasExited) { throw "Server exited: $(Get-Content -LiteralPath $errorLog -Raw)" }
                if (Test-Path -LiteralPath $errorLog) {
                    $ready = Get-Content -LiteralPath $errorLog | Select-String ' on (http://\S+) with WASI' | Select-Object -First 1
                    if ($ready) { break }
                }
                Start-Sleep -Milliseconds 50
            }
            if (-not $ready) { throw 'Server readiness deadline exceeded' }
            $url = $ready.Matches[0].Groups[1].Value + $RequestPath
            $cold = [WasmdHttpSample]::Fetch($client, $url).GetAwaiter().GetResult()
            if ($cold.Status -ne 200) { throw "Unexpected cold HTTP status $($cold.Status) for $mode/$count" }
            if ($null -eq $expectedDigest) { $expectedDigest = $cold.Digest }
            if ($cold.Digest -ne $expectedDigest) { throw 'Cold response body differs across lifecycle policies' }
            $samples = @()
            $elapsed = [Diagnostics.Stopwatch]::StartNew()
            for ($iteration = 0; $iteration -lt $Iterations; $iteration++) {
                $pending = @(for ($worker = 0; $worker -lt $count; $worker++) {
                    [WasmdHttpSample]::Fetch($client, $url)
                })
                foreach ($task in $pending) {
                    $sample = $task.GetAwaiter().GetResult()
                    if ($sample.Status -ne 200 -or $sample.Digest -ne $expectedDigest) {
                        throw "HTTP status/body mismatch in $mode/$count"
                    }
                    $samples += $sample
                }
            }
            $elapsed.Stop()
            # The client can receive the last response before the worker finishes its log write.
            # Ignore a partial final line, then wait for every handled request's complete record.
            $logDeadline = [Diagnostics.Stopwatch]::StartNew()
            do {
                $metrics = @(Get-Content -LiteralPath $errorLog | Where-Object {
                    $_.StartsWith('{') -and $_.EndsWith('}')
                } | ForEach-Object { $_ | ConvertFrom-Json })
                if ($metrics.Count -ge ($samples.Count + 1)) { break }
                Start-Sleep -Milliseconds 20
            } while ($logDeadline.Elapsed.TotalSeconds -lt 5)
            if ($metrics.Count -lt ($samples.Count + 1)) { throw 'Lifecycle log completion deadline exceeded' }
            $results += [ordered]@{
                policy = $mode; workers = $count; warm_requests = $samples.Count
                cold_request_ms = $cold.Milliseconds
                p50_ms = Get-Percentile $samples 0.50
                p95_ms = Get-Percentile $samples 0.95
                p99_ms = Get-Percentile $samples 0.99
                requests_per_second = $samples.Count / $elapsed.Elapsed.TotalSeconds
                response_bytes = $cold.Bytes; response_sha256 = $cold.Digest
                last_observed_metrics = $metrics | Select-Object -Last 1
            }
        } finally {
            $client.Dispose()
            if (-not $process.HasExited) { $process.Kill() }
            $process.WaitForExit()
            $process.Dispose()
        }
    }
}
[ordered]@{
    schema_version = 1; module = $modulePath; module_sha256 = (Get-FileHash -LiteralPath $modulePath -Algorithm SHA256).Hash
    wasmd = $wasmdPath; wasmd_sha256 = (Get-FileHash -LiteralPath $wasmdPath -Algorithm SHA256).Hash
    request_path = $RequestPath; build_label = $BuildLabel; logs = $runRoot
    notes = 'Loopback HTTP, fresh isolated data per process, no inherited secrets. Compile excluded from cold request. Closed-loop concurrent batches; not open-loop load, RSS or a production capacity claim. Logs/data retained under target. Body equality is required; choose a deterministic unauthenticated GET endpoint.'
    measurements = $results
} | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $Report -Encoding UTF8
Write-Output "HTTP lifecycle report: $Report"
