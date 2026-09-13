[CmdletBinding()]
param([ValidateRange(1,20)][int] $Runs = 3, [string] $OutputDirectory = "target/m24-5-performance")
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$outputRoot = if ([IO.Path]::IsPathRooted($OutputDirectory)) { [IO.Path]::GetFullPath($OutputDirectory) } else { [IO.Path]::GetFullPath((Join-Path $projectRoot $OutputDirectory)) }
New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null
function Invoke-Logged {
    param([string] $Program, [string[]] $Arguments, [string] $Name)
    $previousPreference = $ErrorActionPreference
    $log = Join-Path $outputRoot "$Name.log"
    try { $ErrorActionPreference = "Continue"; & $Program @Arguments *> $log; $code = $LASTEXITCODE }
    finally { $ErrorActionPreference = $previousPreference }
    if ($code -ne 0) { Get-Content -LiteralPath $log -Tail 30 | Write-Host; throw "$Name failed (exit $code)" }
    Write-Host "$Name passed"
}
Push-Location $projectRoot
try {
    Invoke-Logged cargo @("build", "--release", "-p", "wasmd-bench", "--bin", "wasmd-observer-bench", "--features", "cranelift", "--locked", "-j", "1") "release-bench"
    $suffix = if ($env:OS -eq "Windows_NT") { ".exe" } else { "" }
    $runner = Join-Path $projectRoot "target/release/wasmd-observer-bench$suffix"
    $paths = @(& rg --files crates -g '*.rs' -g 'Cargo.toml') + @("Cargo.toml", "Cargo.lock", "scripts/benchmark-observer.ps1", "scripts/check-observer-benchmark.ps1")
    $sources = @($paths | Sort-Object | ForEach-Object { [pscustomobject]@{ path=$_; sha256=(Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant() } })
    $processor = if ($env:OS -eq "Windows_NT") { (Get-CimInstance Win32_Processor | Select-Object -ExpandProperty Name) -join "; " } else { "unavailable" }
    [pscustomobject]@{ captured_utc=[DateTime]::UtcNow.ToString("o"); cpu=$processor; runs=$Runs
        rustc=(& rustc -vV) -join "`n"; git_head=(& git rev-parse HEAD); git_status=(& git status --porcelain) -join "`n"
        binary_sha256=(Get-FileHash -LiteralPath $runner -Algorithm SHA256).Hash.ToLowerInvariant()
        sources=$sources
    } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $outputRoot "provenance.json") -Encoding UTF8
    foreach ($run in 1..$Runs) {
        $backends = if ($run % 2 -eq 1) { @("interpreter", "cranelift") } else { @("cranelift", "interpreter") }
        foreach ($backend in $backends) { Invoke-Logged $runner @((Join-Path $outputRoot "$backend-$run.json"), $backend, "30", "100") "$backend-$run" }
    }
    & (Join-Path $PSScriptRoot "check-observer-benchmark.ps1") -Directory $outputRoot -Runs $Runs
    foreach ($source in $sources) {
        if ((Get-FileHash -LiteralPath $source.path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $source.sha256) { throw "Source changed during measurement: $($source.path)" }
    }
    Write-Host "Observer cost evidence verified: $outputRoot"
} finally { Pop-Location }
