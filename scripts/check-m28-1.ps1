[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string] $PythonExecutable,
    [Parameter(Mandatory = $true)][string] $WasiSpecRoot,
    [Parameter(Mandatory = $true)][string] $ComponentSpecRoot
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$PythonExecutable = (Get-Command $PythonExecutable -ErrorAction Stop).Source
$WasiSpecRoot = (Resolve-Path -LiteralPath $WasiSpecRoot).Path
$ComponentSpecRoot = (Resolve-Path -LiteralPath $ComponentSpecRoot).Path
$outputRoot = Join-Path $projectRoot ('target/m28-1-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $outputRoot | Out-Null
function Invoke-Gate {
    param([string] $Program, [string[]] $Arguments, [string] $Name)
    $previousPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $Program @Arguments *> (Join-Path $outputRoot "$Name.log")
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = $previousPreference }
    if ($code -ne 0) {
        Get-Content (Join-Path $outputRoot "$Name.log") -Tail 35 | Write-Host
        throw "$Name failed (exit $code); reports: $outputRoot"
    }
    Write-Host "$Name passed"
}
Push-Location $projectRoot
try {
    Invoke-Gate $PythonExecutable @('scripts/check-wasi-031-baseline.py', '--self-test') 'checker-tests'
    Invoke-Gate $PythonExecutable @('scripts/check-wasi-031-baseline.py', 'spec/wasi-031-upgrade.json', $WasiSpecRoot, $ComponentSpecRoot) 'source-identity'
    Invoke-Gate rustc @('-Vv') 'rust'
    Invoke-Gate cargo @('test', '-p', 'wasmd-wasi-03', '--test', 'upgrade_031', '--locked', '-j', '1') 'baseline-probes'
    Invoke-Gate cargo @('test', '-p', 'wasmd-wasi-03', '-p', 'wasmd-wasi-02', '-p', 'wasmd-wit', '-p', 'wasmd-component-validation', '-p', 'wasmd-canonical-abi', '--locked', '-j', '1') 'related-regression'
    Invoke-Gate cargo @('clippy', '-p', 'wasmd-wasi-03', '--all-targets', '--locked', '-j', '1', '--', '-D', 'warnings') 'clippy'
    Invoke-Gate cargo @('fmt', '--all', '--', '--check') 'format'
    Invoke-Gate git @('diff', '--check') 'diff-check'
    Copy-Item spec/wasi-031-upgrade.json -Destination $outputRoot
    Write-Host "M28.1 baseline gate passed (not WASI 0.3.1 conformance). Reports: $outputRoot"
} finally { Pop-Location }
