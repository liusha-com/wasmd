[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string] $PythonExecutable,
    [ValidateRange(1, 1000)][int] $StressRounds = 20
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$outputRoot = Join-Path $projectRoot ('target/m25-4-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $outputRoot | Out-Null
function Invoke-Gate {
    param([string] $Program, [string[]] $Arguments, [string] $Name)
    $log = Join-Path $outputRoot "$Name.log"
    $previous = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $Program @Arguments *> $log
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = $previous }
    if ($code -ne 0) { Get-Content -LiteralPath $log -Tail 40 | Write-Host; throw "$Name failed: $code" }
    Write-Host "$Name passed"
}
$saved = @{}
foreach ($name in @('PYTHONPATH','PYTHONDONTWRITEBYTECODE','WASMD_LIBRARY','WASMD_TEST_BACKEND','WASMD_TEST_LIBRARY_MODE')) {
    $saved[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
}
Push-Location $projectRoot
try {
    $env:PYTHONDONTWRITEBYTECODE = '1'
    Invoke-Gate $PythonExecutable @('-c', 'import sys,platform; print(sys.version); print(platform.platform())') 'python-identity'
    Invoke-Gate rustc @('-Vv') 'rust-identity'
    Invoke-Gate cargo @('run','-p','wasmd-c-api-tools','--locked','-j','1','--','check') 'abi-check'
    Invoke-Gate cargo @('test','-p','wasmd-c-api-tools','--locked','-j','1') 'abi-tools-tests'
    Invoke-Gate cargo @('fmt','--all','--','--check') 'format'
    # No network or build isolation; setuptools >= 77 and pip must already exist.
    Invoke-Gate $PythonExecutable @('-m','pip','wheel','--no-index','--no-deps','--no-build-isolation','--wheel-dir',"$outputRoot/wheels",'bindings/python') 'wheel'
    $wheel = @(Get-ChildItem -LiteralPath "$outputRoot/wheels" -Filter '*.whl')
    if ($wheel.Count -ne 1) { throw 'Expected exactly one Python wheel' }
    Invoke-Gate $PythonExecutable @('-m','pip','install','--no-index','--no-deps','--target',"$outputRoot/site",$wheel[0].FullName) 'install'
    $env:PYTHONPATH = "$outputRoot/site"
    Invoke-Gate $PythonExecutable @('-c','import pathlib,sys,wasmd; p=pathlib.Path(wasmd.__file__).resolve(); print(p); assert p.is_relative_to(pathlib.Path(sys.argv[1]).resolve())',"$outputRoot/site") 'installed-import'
    $env:WASMD_LIBRARY = Join-Path $projectRoot 'target/debug/wasmd_c_api.dll'
    foreach ($mode in @('interpreter','cranelift')) {
        $features = if ($mode -eq 'cranelift') { '--all-features' } else { '--no-default-features' }
        Invoke-Gate cargo @('test','-p','wasmd-c-api',$features,'--locked','-j','1') "rust-$mode"
        Invoke-Gate cargo @('build','-p','wasmd-c-api',$features,'--locked','-j','1') "build-$mode"
        Get-FileHash -LiteralPath $env:WASMD_LIBRARY -Algorithm SHA256 | Format-List | Out-File -LiteralPath "$outputRoot/library-$mode.log" -Encoding utf8
        $env:WASMD_TEST_LIBRARY_MODE = $mode
        $backends = if ($mode -eq 'cranelift') { @('interpreter','cranelift') } else { @('interpreter') }
        foreach ($backend in $backends) {
            $env:WASMD_TEST_BACKEND = $backend
            for ($round = 1; $round -le $StressRounds; $round++) {
                Invoke-Gate $PythonExecutable @('-m','unittest','discover','-s','bindings/python/tests','-v') "python-$mode-$backend-$round"
            }
            foreach ($example in @('hello','embedding')) {
                Invoke-Gate $PythonExecutable @("bindings/python/examples/$example.py",$env:WASMD_LIBRARY,'--backend',$backend) "$example-$mode-$backend"
            }
            Invoke-Gate $PythonExecutable @('bindings/python/tests/process_probe.py',$env:WASMD_LIBRARY,'--backend',$backend) "process-$mode-$backend"
        }
    }
    Invoke-Gate git @('diff','--check') 'diff-check'
    Write-Host "M25.4 local acceptance passed. Reports: $outputRoot"
} finally {
    foreach ($entry in $saved.GetEnumerator()) { [Environment]::SetEnvironmentVariable($entry.Key, $entry.Value, 'Process') }
    Pop-Location
}
