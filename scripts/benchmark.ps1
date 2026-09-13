param(
    [string]$Output = "target/m11-benchmark.md",
    [string]$JsonOutput = "target/m11-benchmark.json",
    [int]$StartupIterations = 20,
    [int]$CompileIterations = 50,
    [int]$InstantiateIterations = 2000,
    [int]$InvokeIterations = 200000,
    [int]$AsyncDispatchIterations = 20000,
    [int]$InterpreterIterations = 20000
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$cargo = Join-Path $env:USERPROFILE ".cargo/bin/cargo.exe"
& $cargo build --locked --release -p wasmd-bench -p wasmd-cli

$isWindowsHost = [System.Runtime.InteropServices.RuntimeInformation]::IsOSPlatform(
    [System.Runtime.InteropServices.OSPlatform]::Windows
)
$executableSuffix = if ($isWindowsHost) { ".exe" } else { "" }
$cli = Join-Path $root "target/release/wasmd$executableSuffix"
$bench = Join-Path $root "target/release/wasmd-bench$executableSuffix"
$startupSamples = @()
for ($iteration = 0; $iteration -lt $StartupIterations; $iteration++) {
    $timer = [System.Diagnostics.Stopwatch]::StartNew()
    & $cli --version | Out-Null
    $timer.Stop()
    $startupSamples += $timer.Elapsed.TotalMilliseconds
}
$startupSamples = @($startupSamples | Sort-Object)
$startupMedianMs = $startupSamples[[Math]::Floor($startupSamples.Count / 2)]

$jsonPath = Join-Path $root $JsonOutput
$errorPath = Join-Path $root "target/m11-benchmark.stderr.log"
$process = Start-Process $bench `
    -ArgumentList @($CompileIterations, $InstantiateIterations, $InvokeIterations, $AsyncDispatchIterations, $InterpreterIterations) `
    -WindowStyle Hidden `
    -RedirectStandardOutput $jsonPath `
    -RedirectStandardError $errorPath `
    -PassThru
$peakRssBytes = 0
do {
    $process.Refresh()
    if ($process.WorkingSet64 -gt $peakRssBytes) { $peakRssBytes = $process.WorkingSet64 }
    if (-not $process.HasExited) { Start-Sleep -Milliseconds 5 }
} while (-not $process.HasExited)
$process.WaitForExit()
$process.Refresh()
if ($null -ne $process.ExitCode -and $process.ExitCode -ne 0) {
    throw "benchmark exited with $($process.ExitCode)"
}
$data = Get-Content -LiteralPath $jsonPath -Raw | ConvertFrom-Json

$reportPath = Join-Path $root $Output
$report = @"
# Wasmd M11 performance baseline

- Build: release, LTO=thin, codegen-units=1
- Host: $([System.Runtime.InteropServices.RuntimeInformation]::OSDescription), $([System.Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture)
- Startup median ($StartupIterations processes): $([Math]::Round($startupMedianMs, 3)) ms
- WAT compile: $($data.wat_compile_ns_per_op) ns/op
- Wasm compile+validate: $($data.wasm_compile_ns_per_op) ns/op
- Portable cache load+validate: $($data.cache_load_ns_per_op) ns/op
- Instantiate: $($data.instantiate_ns_per_op) ns/op
- Invoke: $($data.invoke_ns_per_op) ns/op
- Invoke throughput: $($data.invoke_per_second) ops/s
- Async dispatch: $($data.async_dispatch_ns_per_op) ns/op
- Async dispatch throughput: $($data.async_dispatch_per_second) ops/s
- Compact interpreter: $($data.interpreter_ns_per_instruction) ns/instruction
- Compact interpreter throughput: $($data.interpreter_instructions_per_second) instructions/s
- Benchmark peak RSS: $peakRssBytes bytes
- Prelink ($($data.preinstantiation.imports) imports): $($data.preinstantiation.prelink_ns_per_op) ns/op
- Ordinary instantiate (same imported module): $($data.preinstantiation.ordinary_instantiate_ns_per_op) ns/op
- Prelinked instantiate (same imported module): $($data.preinstantiation.prelinked_instantiate_ns_per_op) ns/op
Iterations: compile=$CompileIterations, instantiate=$InstantiateIterations, invoke=$InvokeIterations, async-dispatch=$AsyncDispatchIterations, interpreter=$InterpreterIterations.
Raw JSON: ``$JsonOutput``.
"@
$report | Set-Content -LiteralPath $reportPath -Encoding utf8
Write-Output $report
