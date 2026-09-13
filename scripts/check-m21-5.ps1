[CmdletBinding()]
param(
    [string] $ThreadsSpecRoot,
    [ValidateRange(1, 1000)][int] $StressRounds = 20,
    [switch] $Fetch,
    [switch] $SkipWorkspace,
    [switch] $SkipCore
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
if (-not $ThreadsSpecRoot) { $ThreadsSpecRoot = Join-Path $projectRoot "target/threads-spec" }
$threadsRoot = [IO.Path]::GetFullPath($ThreadsSpecRoot)
$revision = "cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0"
$outputRoot = Join-Path $projectRoot "target/m21-5-acceptance"
New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null

function Invoke-Gate {
    param([string] $Program, [string[]] $Arguments, [string] $Log)
    # Windows PowerShell 5.1 wraps native stderr as ErrorRecords, including Cargo progress.
    $previousPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = "Continue"
        & $Program @Arguments *> $Log
        $gateExit = $LASTEXITCODE
    }
    finally { $ErrorActionPreference = $previousPreference }
    if ($gateExit -ne 0) {
        Get-Content -LiteralPath $Log -Tail 40 | Write-Host
        throw "$Program gate failed (exit $gateExit): $Log"
    }
}

Push-Location $projectRoot
try {
    if (-not (Test-Path -LiteralPath $threadsRoot)) {
        if (-not $Fetch) { throw "Threads checkout missing. Re-run with -Fetch to download the pinned public specification." }
        Invoke-Gate git @("-c", "core.autocrlf=false", "clone", "--no-checkout", "--filter=blob:none", "--sparse", "https://github.com/WebAssembly/threads.git", $threadsRoot) (Join-Path $outputRoot "fetch.log")
        Invoke-Gate git @("-C", $threadsRoot, "config", "core.autocrlf", "false") (Join-Path $outputRoot "checkout-config.log")
        Invoke-Gate git @("-C", $threadsRoot, "sparse-checkout", "set", "test/core/threads", "document/core/exec", "document/core/valid") (Join-Path $outputRoot "sparse.log")
        Invoke-Gate git @("-C", $threadsRoot, "checkout", "--detach", $revision) (Join-Path $outputRoot "checkout.log")
    }
    # Existing checkouts are read-only: never pull/reset/rewrite a user's specification tree.
    $actualRevision = & git -C $threadsRoot rev-parse HEAD
    if ($LASTEXITCODE -ne 0 -or $actualRevision -ne $revision) { throw "Threads revision mismatch: expected $revision, found $actualRevision" }
    $changes = @(& git -C $threadsRoot status --porcelain --untracked-files=all -- test/core/threads document/core/exec/instructions.rst document/core/valid/instructions.rst)
    if ($LASTEXITCODE -ne 0 -or $changes.Count -ne 0) { throw "Pinned Threads source has local changes" }
    $prose = @{
        "document/core/exec/instructions.rst" = "8b74695d86f6200fc201bf4dddfd527df111ca1ed3f7557bd71817defdadf5fa"
        "document/core/valid/instructions.rst" = "2185c3e8b5fcb2694d17500b06f08e1663f94316f7e1be3cdafd337861af0fad"
    }
    foreach ($name in $prose.Keys) {
        if ((Get-FileHash -LiteralPath (Join-Path $threadsRoot $name) -Algorithm SHA256).Hash.ToLowerInvariant() -ne $prose[$name]) { throw "Normative source hash mismatch: $name" }
    }
    # Each native gate is serial and keeps its complete output. No remote CI or publication.
    if (-not $SkipWorkspace) {
        Invoke-Gate cargo @("test", "--workspace", "--all-features", "--locked", "-j", "1") (Join-Path $outputRoot "workspace.log")
        Invoke-Gate cargo @("test", "-p", "wasmd", "-p", "wasmd-spec-test", "--no-default-features", "--locked", "-j", "1") (Join-Path $outputRoot "interpreter-only.log")
        Invoke-Gate cargo @("clippy", "--workspace", "--all-targets", "--all-features", "--locked", "-j", "1", "--", "-D", "warnings") (Join-Path $outputRoot "clippy.log")
        Invoke-Gate cargo @("fmt", "--all", "--", "--check") (Join-Path $outputRoot "format.log")
        Invoke-Gate git @("diff", "--check") (Join-Path $outputRoot "diff-check.log")
    }
    Invoke-Gate cargo @("build", "-p", "wasmd-spec-test", "--features", "cranelift", "--bin", "wasmd-spec-test", "--locked", "-j", "1") (Join-Path $outputRoot "build-runner.log")
    $runner = Join-Path $projectRoot "target/debug/wasmd-spec-test.exe"
    if (-not (Test-Path -LiteralPath $runner)) { $runner = Join-Path $projectRoot "target/debug/wasmd-spec-test" }
    $suite = Join-Path $threadsRoot "test/core/threads"
    foreach ($backend in @("interpreter", "cranelift")) {
        for ($round = 1; $round -le $StressRounds; $round++) {
            $report = Join-Path $outputRoot "threads-$backend-$round.md"
            Invoke-Gate $runner @($suite, $report, $backend, "threads") (Join-Path $outputRoot "threads-$backend-$round.log")
            $contents = Get-Content -LiteralPath $report -Raw
            if ($contents -notmatch '(?m)^- Passed directives: 551\r?$' -or $contents -notmatch '(?m)^- Files: 13\r?$') { throw "Pinned Threads directive/file count changed: $report" }
        }
        Write-Host "$backend Threads: $StressRounds rounds x 551 directives passed"
        if (-not $SkipCore) {
            & (Join-Path $PSScriptRoot "check-spec.ps1")
            Invoke-Gate $runner @("D:\code\spec\test\core", (Join-Path $outputRoot "core-$backend.md"), $backend, "core") (Join-Path $outputRoot "core-$backend.log")
        }
    }
    Write-Host "M21.5 local gates passed. Workspace omitted=$([bool]$SkipWorkspace); Core omitted=$([bool]$SkipCore). Reports: $outputRoot"
}
finally { Pop-Location }
