[CmdletBinding()]
param(
    [string] $CoreSpecRoot = "D:\code\spec",
    [string] $ThreadsSpecRoot,
    [ValidateRange(1, 1000)][int] $StressRounds = 20
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
if (-not $ThreadsSpecRoot) { $ThreadsSpecRoot = Join-Path $projectRoot "target/threads-spec" }
$threadsRoot = [IO.Path]::GetFullPath($ThreadsSpecRoot)
$outputRoot = Join-Path $projectRoot "target/m22-5-acceptance"
New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null

function Assert-ThreadsBaseline {
    $revision = & git -C $threadsRoot rev-parse HEAD
    if ($LASTEXITCODE -ne 0 -or $revision -ne "cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0") { throw "Pinned Threads revision mismatch" }
    $changes = @(& git -C $threadsRoot status --porcelain --untracked-files=all -- test/core/threads document/core/exec/instructions.rst document/core/valid/instructions.rst)
    if ($LASTEXITCODE -ne 0 -or $changes.Count -ne 0) { throw "Pinned Threads source has local changes" }
    $prose = @{
        "document/core/exec/instructions.rst" = "8b74695d86f6200fc201bf4dddfd527df111ca1ed3f7557bd71817defdadf5fa"
        "document/core/valid/instructions.rst" = "2185c3e8b5fcb2694d17500b06f08e1663f94316f7e1be3cdafd337861af0fad"
    }
    foreach ($name in $prose.Keys) {
        if ((Get-FileHash -LiteralPath (Join-Path $threadsRoot $name) -Algorithm SHA256).Hash.ToLowerInvariant() -ne $prose[$name]) { throw "Normative Threads source hash mismatch: $name" }
    }
}

Push-Location $projectRoot
try {
    # Only read existing normative checkouts. No fetch, reset, fixture rewrite or remote CI.
    Assert-ThreadsBaseline
    $archive = Join-Path $projectRoot "docs/benchmarks/m22-4-windows-x86_64-gc-release.zip"
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant() -ne "89b1d1494b23f518efad157252677857ea3a5961848fba93a8fb17ea00436aa4") { throw "Historical M22.4 evidence archive changed" }
    & (Join-Path $PSScriptRoot "check-m22-1.ps1") -Checkpoint "M22.5" `
        -CoreSpecRoot $CoreSpecRoot -ThreadsSpecRoot $threadsRoot -StressRounds $StressRounds
    # Fresh release evidence in a distinct directory, never overwrite the M22.4 archive.
    $benchmarkRoot = Join-Path $outputRoot "benchmark"
    & (Join-Path $PSScriptRoot "benchmark-gc.ps1") -OutputDirectory $benchmarkRoot
    & (Join-Path $PSScriptRoot "test-gc-benchmark-checker.ps1") -Directory $benchmarkRoot
    & (Join-Path $PSScriptRoot "check-spec.ps1") -SpecRoot $CoreSpecRoot
    Assert-ThreadsBaseline
    Write-Host "M22.5 final local acceptance passed. Reports: $outputRoot"
} finally { Pop-Location }
