param(
    [string]$Python = 'python3',
    [string]$Output = 'target/m27-local'
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Output | Out-Null
function Invoke-Gate([string]$Name, [scriptblock]$Command) {
    & $Command 2>&1 | Tee-Object -FilePath (Join-Path $Output "$Name.log")
    if ($LASTEXITCODE -ne 0) { throw "$Name failed ($LASTEXITCODE)" }
}
Invoke-Gate 'format' { cargo fmt --all -- --check }
Invoke-Gate 'clippy' { cargo clippy --locked -p wasmd-bench --bin wasmd-governance-probe -- -D warnings }
Invoke-Gate 'statistics' { & $Python -m unittest discover -s scripts -p test_performance_gate.py -v }
Invoke-Gate 'calibration' { & $Python -m unittest discover -s scripts -p test_performance_calibrate.py -v }
Invoke-Gate 'outcomes' { & $Python -m unittest discover -s scripts -p test_interop.py -v }
Write-Output 'M27 policy checks passed. Paired performance and four-engine executions are separate measured gates.'
