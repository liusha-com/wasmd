param(
    [string]$Output = "target/m11-differential.md"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$tools = Join-Path $root "target/tools"
New-Item -ItemType Directory -Force -Path $tools | Out-Null

function Get-VerifiedArchive {
    param([string]$Uri, [string]$Path, [string]$Sha256)
    if (-not (Test-Path -LiteralPath $Path)) {
        Invoke-WebRequest -Uri $Uri -OutFile $Path
    }
    $actual = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $Sha256) { throw "checksum mismatch for $Path" }
}

$wabtArchive = Join-Path $tools "wabt-1.0.41-windows-x64.tar.gz"
Get-VerifiedArchive `
    -Uri "https://github.com/WebAssembly/wabt/releases/download/1.0.41/wabt-1.0.41-windows-x64.tar.gz" `
    -Path $wabtArchive `
    -Sha256 "37285ec7244384ffd382841f93fd23335aae846c92016a132d765c60f27a2f31"
$wabtRoot = Join-Path $tools "wabt-1.0.41"
if (-not (Test-Path -LiteralPath $wabtRoot)) { tar -xf $wabtArchive -C $tools }

$wasmtimeArchive = Join-Path $tools "wasmtime-v45.0.0-x86_64-windows.zip"
Get-VerifiedArchive `
    -Uri "https://github.com/bytecodealliance/wasmtime/releases/download/v45.0.0/wasmtime-v45.0.0-x86_64-windows.zip" `
    -Path $wasmtimeArchive `
    -Sha256 "edb9572c6e8ae7c51053af826a8bc85bf205a759c9e83ddb08a941b26e297706"
$wasmtimeRoot = Join-Path $tools "wasmtime-v45.0.0-x86_64-windows"
if (-not (Test-Path -LiteralPath $wasmtimeRoot)) {
    Expand-Archive -LiteralPath $wasmtimeArchive -DestinationPath $tools
}

$wat2wasm = Join-Path $wabtRoot "bin/wat2wasm.exe"
$wasmInterp = Join-Path $wabtRoot "bin/wasm-interp.exe"
$wasmtime = Join-Path $wasmtimeRoot "wasmtime.exe"
$cargo = Join-Path $env:USERPROFILE ".cargo/bin/cargo.exe"
& $cargo build --locked --release -p wasmd-cli
$wasmd = Join-Path $root "target/release/wasmd.exe"
$wat = Join-Path $root "tests/differential/vectors.wat"
$wasm = Join-Path $root "target/m11-differential.wasm"
& $wat2wasm $wat -o $wasm
if ($LASTEXITCODE -ne 0) { throw "wat2wasm failed" }

$functions = @(
    @{ Name = "i32_add"; Type = "i32" },
    @{ Name = "i32_sub"; Type = "i32" },
    @{ Name = "i32_mul"; Type = "i32" },
    @{ Name = "i32_div_s"; Type = "i32" },
    @{ Name = "i64_mul"; Type = "i64" },
    @{ Name = "select_value"; Type = "i32" },
    @{ Name = "memory_roundtrip"; Type = "i32" }
)
$referenceOutput = (& $wasmInterp $wasm --run-all-exports) -join "`n"
$rows = @()
foreach ($case in $functions) {
    $name = $case.Name
    $type = $case.Type
    $wasmdResult = (& $wasmd run $wat --invoke $name --json | ConvertFrom-Json)
    if ($LASTEXITCODE -ne 0) { throw "Wasmd failed for $name" }
    $wasmdValue = [int64]$wasmdResult.results[0].value
    $wasmtimeValue = [int64]((& $wasmtime run --invoke $name $wasm | Select-Object -Last 1).Trim())
    if ($LASTEXITCODE -ne 0) { throw "Wasmtime failed for $name" }
    $pattern = [regex]::Escape($name) + "\(\) => " + $type + ":(-?\d+)"
    $match = [regex]::Match($referenceOutput, $pattern)
    if (-not $match.Success) { throw "wasm-interp output missing $name" }
    $referenceValue = [int64]$match.Groups[1].Value
    if ($wasmdValue -ne 42 -or $wasmtimeValue -ne 42 -or $referenceValue -ne 42) {
        throw "differential mismatch for ${name}: wasmd=$wasmdValue wasmtime=$wasmtimeValue reference=$referenceValue"
    }
    $rows += "| $name | $type | $wasmdValue | $referenceValue | $wasmtimeValue |"
}

$reportPath = Join-Path $root $Output
$report = @"
# Wasmd M11 differential report

- Wasmd: workspace release build
- Reference stack interpreter: WABT wasm-interp 1.0.41
- Mainstream runtime: Wasmtime 45.0.0
- Result: $($functions.Count) vectors matched

| Export | Type | Wasmd | wasm-interp | Wasmtime |
|---|---|---:|---:|---:|
$($rows -join "`n")
"@
$report | Set-Content -LiteralPath $reportPath -Encoding utf8
Write-Output $report
