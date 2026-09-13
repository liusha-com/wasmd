[CmdletBinding()]
param([string] $OutputDirectory = "target/m25-1-acceptance")
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$outputRoot = [IO.Path]::GetFullPath((Join-Path $projectRoot $OutputDirectory))
New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null
Push-Location $projectRoot
try {
    if ($env:OS -ne "Windows_NT") { throw "This native gate currently validates Windows MSVC x64 only; cross-platform gates are M25.3" }
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($LASTEXITCODE -ne 0 -or -not $vs) { throw "MSVC x64 compiler tools not found" }
    $devcmd = Join-Path $vs "Common7/Tools/VsDevCmd.bat"
    $library = Join-Path $projectRoot "target/debug/wasmd_c_api.dll.lib"
    $dll = Join-Path $projectRoot "target/debug/wasmd_c_api.dll"
    if (-not (Test-Path -LiteralPath $library) -or -not (Test-Path -LiteralPath $dll)) { throw "Build wasmd-c-api before native gate" }
    Copy-Item -LiteralPath $dll -Destination (Join-Path $outputRoot "wasmd_c_api.dll") -Force
    foreach ($example in @("hello", "embedding")) {
    foreach ($language in @("c", "cpp")) {
        $mode = if ($language -eq "c") { "/TC /std:c11" } else { "/TP /std:c++17" }
        $exe = Join-Path $outputRoot "$example-$language.exe"
        $obj = Join-Path $outputRoot "$example-$language.obj"
        $command = "`"$devcmd`" -no_logo -arch=x64 -host_arch=x64 && cl /nologo $mode /W4 /WX /I crates\wasmd-c-api\include crates\wasmd-c-api\examples\$example.c /Fo`"$obj`" /Fe`"$exe`" /link `"$library`""
        $log = Join-Path $outputRoot "native-$example-$language-build.log"
        & cmd /d /s /c $command *> $log
        if ($LASTEXITCODE -ne 0) { Get-Content -LiteralPath $log -Tail 30; throw "Native $language build failed" }
        $text = & $exe
        $expected = if ($example -eq "hello") { 'wasmd C ABI v1: answer=42' } else { 'wasmd C ABI v1.1: host=42 memory=ok' }
        if ($LASTEXITCODE -ne 0 -or $text -notmatch [regex]::Escape($expected)) { throw "Native $example $language invocation failed" }
        $text | Set-Content -LiteralPath (Join-Path $outputRoot "native-$example-$language-run.log") -Encoding UTF8
        Write-Host "Native $language DLL invocation passed: $text"
    }
    }
    $exportsLog = Join-Path $outputRoot "exports.log"
    & cmd /d /s /c "`"$devcmd`" -no_logo -arch=x64 -host_arch=x64 && dumpbin /nologo /exports `"$dll`"" *> $exportsLog
    if ($LASTEXITCODE -ne 0) { throw "Cannot inspect DLL exports" }
    $exports = Get-Content -LiteralPath $exportsLog -Raw
    $header = Get-Content crates/wasmd-c-api/include/wasmd.h -Raw
    $rust = Get-Content crates/wasmd-c-api/src/ffi.rs -Raw
    $declared = @([regex]::Matches($header, '\bwasmd_v1_[a-z_]+\s*\(') | ForEach-Object { $_.Value.TrimEnd('(').Trim() } | Sort-Object -Unique)
    $actual = @([regex]::Matches($exports, '\bwasmd_v1_[a-z_]+\b') | ForEach-Object Value | Sort-Object -Unique)
    $implemented = @([regex]::Matches($rust, 'fn (wasmd_v1_[a-z_]+)\(') | ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique)
    if ($actual.Count -ne 18 -or (Compare-Object $declared $actual) -or (Compare-Object $actual $implemented)) { throw "Header/export set mismatch" }
    Write-Host "Versioned header/Rust/DLL symbol set matched (18 exports)"
} finally { Pop-Location }
