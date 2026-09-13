[CmdletBinding()]
param([Parameter(Mandatory=$true)][string] $PythonExecutable)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$out = Join-Path $repo ('target/m25-5-benchmark-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $out | Out-Null
Push-Location $repo
try {
    & rustc -Vv | Out-File "$out/rust.log" -Encoding utf8
    try {
        $ErrorActionPreference = 'Continue'
        & cargo build -p wasmd-c-api --release --all-features --locked -j 1 *> "$out/build.log"
        $buildExit = $LASTEXITCODE
    } finally { $ErrorActionPreference = 'Stop' }
    if ($buildExit -ne 0) { Get-Content "$out/build.log" -Tail 30; throw 'Release build failed' }
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $vs) { throw 'MSVC not found' }
    $devcmd = Join-Path $vs 'Common7/Tools/VsDevCmd.bat'
    Copy-Item -LiteralPath target/release/wasmd_c_api.dll -Destination $out
    $library = Join-Path $repo 'target/release/wasmd_c_api.dll.lib'
    $command = "`"$devcmd`" -no_logo -arch=x64 -host_arch=x64 && cl /nologo /O2 /MD /TC /std:c11 /W4 /WX /I crates\wasmd-c-api\include crates\wasmd-c-api\examples\benchmark.c /Fo`"$out\benchmark.obj`" /Fe`"$out\benchmark.exe`" /link `"$library`""
    & cmd /d /s /c $command *> "$out/native-build.log"
    if ($LASTEXITCODE -ne 0) { Get-Content "$out/native-build.log"; throw 'C benchmark build failed' }
    & cmd /d /s /c "`"$devcmd`" -no_logo -arch=x64 -host_arch=x64 && dumpbin /nologo /dependents `"$out\benchmark.exe`"" *> "$out/dependencies.log"
    if ($LASTEXITCODE -ne 0 -or (Get-Content "$out/dependencies.log" -Raw) -notmatch 'wasmd_c_api.dll') { throw 'Expected actual DLL linkage' }
    & $PythonExecutable scripts/check-c-api-benchmark.py --self-test *> "$out/checker-tests.log"
    if ($LASTEXITCODE -ne 0) { throw 'Checker self-test failed' }
    foreach ($backend in 0,1) {
        & "$out/benchmark.exe" "$backend" | Out-File "$out/backend-$backend.csv" -Encoding utf8
        if ($LASTEXITCODE -ne 0) { throw 'Native measurement failed' }
        & $PythonExecutable scripts/check-c-api-benchmark.py "$out/backend-$backend.csv" "$backend" "$out/backend-$backend.json"
        if ($LASTEXITCODE -ne 0) { throw 'Benchmark grid failed' }
    }
    Get-FileHash -LiteralPath "$out/wasmd_c_api.dll","$out/benchmark.exe",crates/wasmd-c-api/examples/benchmark.c,scripts/check-c-api-benchmark.py | Format-List | Out-File "$out/hashes.log" -Encoding utf8
    Write-Host "C ABI Release measurements passed: $out"
} finally { Pop-Location }
