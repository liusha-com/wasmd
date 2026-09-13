[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string] $CoreTestRoot,
    [Parameter(Mandatory = $true)][string] $ComponentSpecRoot,
    [Parameter(Mandatory = $true)][string] $WasiSuiteRoot,
    [Parameter(Mandatory = $true)][string] $Output,
    [string] $BinaryRoot = 'target/release',
    [string] $CliPath = 'target/debug/wasmd.exe'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
New-Item -ItemType Directory -Path $Output -ErrorAction Stop | Out-Null
$suffix = if ($IsWindows) { '.exe' } else { '' }
function Invoke-Recorded([string] $Name, [string] $Program, [string[]] $Arguments) {
    $record = @{ program = $Program; arguments = $Arguments }
    $record | ConvertTo-Json -Depth 5 | Set-Content (Join-Path $Output "$Name.command.json")
    & $Program @Arguments *> (Join-Path $Output "$Name.log")
    if ($LASTEXITCODE -ne 0) { throw "$Name failed; see $Output/$Name.log" }
    Write-Host "$Name passed"
}
# Source identities must be verified before this execution-only matrix.
# ComponentSpecRoot is the complete checkout root, preserving the M28.1-7 corpus including upstream NYI files.
foreach ($backend in @('interpreter', 'cranelift')) {
    Invoke-Recorded "core-$backend" (Join-Path $BinaryRoot "wasmd-spec-test$suffix") @(
        $CoreTestRoot, (Join-Path $Output "core-$backend.md"), $backend)
    $core = Get-Content (Join-Path $Output "core-$backend.log") -Raw
    if ($core -notmatch 'files=258 passed=65294 failed=0 skipped=0') { throw 'Core totals changed' }
    foreach ($profile in @('sync', 'async')) {
        $name = "component-$profile-$backend"
        Invoke-Recorded $name (Join-Path $BinaryRoot "wasmd-component-spec-test$suffix") @(
            $ComponentSpecRoot, (Join-Path $Output "$name.md"), $backend, $profile)
        $log = Get-Content (Join-Path $Output "$name.log") -Raw
        $expected = if ($profile -eq 'sync') { 'files=29 passed=1118 failed=0' } else { 'files=35 passed=259 failed=0' }
        $report = Get-Content (Join-Path $Output "$name.md") -Raw
        $disputes = if ($profile -eq 'sync') { 0 } else { 55 }
        if ($log -notmatch $expected -or $report -notmatch "(?m)^- Disputed directives: $disputes\r?$" -or
            $report -notmatch '(?m)^- Deferred directives: 0\r?$') { throw "Component totals changed: $name" }
    }
}
Invoke-Recorded 'wasi-preview1' $CliPath @('test-wasi', $WasiSuiteRoot, '--revision',
    '9f80ca35444cfd9e63100725615140a346652e6c', '--report', (Join-Path $Output 'wasi-preview1.md'), '--json')
$wasi = Get-Content (Join-Path $Output 'wasi-preview1.log') -Raw | ConvertFrom-Json
if ($wasi.tests -ne 72 -or $wasi.failed -ne 0 -or $wasi.unsupported -ne 0 -or
    $wasi.skipped -ne 0 -or ($wasi.passed + $wasi.host_limited) -ne 72) {
    throw 'WASI Preview 1 baseline totals changed'
}
Write-Host 'Execution matrix finished; platform/permission limits remain explicit in reports.'
