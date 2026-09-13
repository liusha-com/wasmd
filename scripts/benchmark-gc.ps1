[CmdletBinding()]
param(
    [ValidateRange(1, 1000)][int] $Samples = 30,
    [ValidateRange(128, 4096)][int] $Objects = 256,
    [ValidateRange(1, 20)][int] $Runs = 3,
    [string] $OutputDirectory = "target/m22-4-benchmark"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
if ($Objects % 16 -ne 0) { throw "Objects must be a multiple of 16." }
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$outputRoot = if ([IO.Path]::IsPathRooted($OutputDirectory)) {
    [IO.Path]::GetFullPath($OutputDirectory)
} else { [IO.Path]::GetFullPath((Join-Path $projectRoot $OutputDirectory)) }
New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null

function Invoke-Logged {
    param([string] $Program, [string[]] $Arguments, [string] $Name)
    Get-Command $Program -ErrorAction Stop | Out-Null
    $log = Join-Path $outputRoot "$Name.log"
    $previousPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = "Continue"
        & $Program @Arguments *> $log
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = $previousPreference }
    if ($code -ne 0) { Get-Content -LiteralPath $log -Tail 30 | Write-Host; throw "$Name failed (exit $code)" }
    Write-Host "$Name passed"
}

Push-Location $projectRoot
try {
    Invoke-Logged cargo @("test", "-p", "wasmd-bench", "--bin", "wasmd-gc-bench", "--features", "cranelift", "--locked", "-j", "1") "contracts"
    Invoke-Logged cargo @("test", "-p", "wasmd-bench", "--bin", "wasmd-gc-bench", "--no-default-features", "--locked", "-j", "1") "interpreter-contracts"
    Invoke-Logged cargo @("clippy", "-p", "wasmd-bench", "--all-targets", "--all-features", "--locked", "-j", "1", "--", "-D", "warnings") "clippy"
    Invoke-Logged cargo @("clippy", "-p", "wasmd-bench", "--all-targets", "--no-default-features", "--locked", "-j", "1", "--", "-D", "warnings") "interpreter-clippy"
    Invoke-Logged cargo @("fmt", "--all", "--", "--check") "format"
    Invoke-Logged git @("diff", "--check") "diff-check"
    Invoke-Logged cargo @("build", "--release", "-p", "wasmd-bench", "--bin", "wasmd-gc-bench", "--features", "cranelift", "--locked", "-j", "1") "release-build"
    $runner = Join-Path $projectRoot "target/release/wasmd-gc-bench.exe"
    if (-not (Test-Path -LiteralPath $runner)) { $runner = Join-Path $projectRoot "target/release/wasmd-gc-bench" }
    $paths = @(& rg --files crates -g '*.rs' -g 'Cargo.toml') + @("Cargo.toml", "Cargo.lock", "scripts/benchmark-gc.ps1", "scripts/check-gc-benchmark.ps1")
    $sources = @($paths | Sort-Object | ForEach-Object {
        [pscustomobject]@{ path = $_; sha256 = (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant() }
    })
    $processor = if ($env:OS -eq "Windows_NT") { (Get-CimInstance Win32_Processor | Select-Object -ExpandProperty Name) -join "; " } else { "see report arch/parallelism; CPU model unavailable" }
    [pscustomobject]@{
        captured_utc = [DateTime]::UtcNow.ToString("o")
        cpu = $processor
        samples = $Samples
        objects = $Objects
        runs = $Runs
        binary_sha256 = (Get-FileHash -LiteralPath $runner -Algorithm SHA256).Hash.ToLowerInvariant()
        sources = $sources
    } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $outputRoot "provenance.json") -Encoding UTF8
    for ($run = 1; $run -le $Runs; $run++) {
        $backends = if ($run % 2 -eq 1) { @("interpreter", "cranelift") } else { @("cranelift", "interpreter") }
        foreach ($backend in $backends) {
            $name = "$backend-$run"
            Invoke-Logged $runner @((Join-Path $outputRoot "$name.json"), "$Samples", "$Objects", $backend) $name
        }
    }
    & (Join-Path $PSScriptRoot "check-gc-benchmark.ps1") -Directory $outputRoot -Runs $Runs -Samples $Samples -Objects $Objects
    foreach ($source in $sources) {
        if ((Get-FileHash -LiteralPath $source.path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $source.sha256) { throw "Source changed during measurement: $($source.path)" }
    }
    Write-Host "M22.4 release measurements verified; no wall-clock threshold. Reports: $outputRoot"
} finally { Pop-Location }
