[CmdletBinding()]
param([string] $OutputDirectory = "target/c-api-linkage", [string] $LibraryDirectory = "target/debug")
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$outputRoot = [IO.Path]::GetFullPath((Join-Path $projectRoot $OutputDirectory))
$libraryRoot = [IO.Path]::GetFullPath((Join-Path $projectRoot $LibraryDirectory))
New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null
Push-Location $projectRoot
try {
    if ($env:OS -ne "Windows_NT") { throw "Use check-c-api-linkage.sh on Linux/macOS" }
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($LASTEXITCODE -ne 0 -or -not $vs) { throw "MSVC x64 tools not found" }
    $devcmd = Join-Path $vs "Common7/Tools/VsDevCmd.bat"
    $metadata = & cargo metadata --format-version 1 --locked --offline --filter-platform x86_64-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw "Cannot locate locked Windows import library" }
    $package = ($metadata | ConvertFrom-Json).packages | Where-Object { $_.name -eq 'windows_x86_64_msvc' -and $_.version -eq '0.52.6' }
    $windowsImport = Join-Path (Split-Path -Parent $package.manifest_path) 'lib/windows.0.52.0.lib'
    Copy-Item -LiteralPath $windowsImport -Destination $libraryRoot -Force
    $dll = Join-Path $libraryRoot "wasmd_c_api.dll"
    $baseline = Get-Content crates/wasmd-c-api/abi/v1.1.txt -Raw
    $expectedSymbols = @([regex]::Matches($baseline, '\bwasmd_v1_[a-z_]+\s*\(') | ForEach-Object { $_.Value.TrimEnd('(').Trim() } | Sort-Object -Unique)
    foreach ($linkage in @('dynamic','static')) {
        $runRoot = Join-Path $outputRoot $linkage
        New-Item -ItemType Directory -Path $runRoot -Force | Out-Null
        if ($linkage -eq 'dynamic') {
            Copy-Item -LiteralPath $dll -Destination $runRoot -Force
            $library = Join-Path $libraryRoot 'wasmd_c_api.dll.lib'
            $extra = ''
        } else {
            $library = Join-Path $libraryRoot 'wasmd_c_api.lib'
            $extra = "`"$windowsImport`" bcrypt.lib advapi32.lib legacy_stdio_definitions.lib kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib"
        }
        foreach ($example in @('hello','embedding')) {
            foreach ($language in @('c','cpp')) {
                $mode = if ($language -eq 'c') { '/TC /std:c11' } else { '/TP /std:c++17' }
                $exe = Join-Path $runRoot "$example-$language.exe"
                $obj = Join-Path $runRoot "$example-$language.obj"
                $log = Join-Path $runRoot "$example-$language-build.log"
                $command = "`"$devcmd`" -no_logo -arch=x64 -host_arch=x64 && cl /nologo /MD $mode /W4 /WX /I crates\wasmd-c-api\include crates\wasmd-c-api\examples\$example.c /Fo`"$obj`" /Fe`"$exe`" /link `"$library`" $extra"
                & cmd /d /s /c $command *> $log
                if ($LASTEXITCODE -ne 0) { Get-Content $log -Tail 25; throw "Native $linkage $language compile/link failed" }
                $output = & $exe
                $expected = if ($example -eq 'hello') { 'wasmd C ABI v1: answer=42' } else { 'wasmd C ABI v1.1: host=42 memory=ok' }
                if ($LASTEXITCODE -ne 0 -or $output -notcontains $expected) { throw 'Unexpected native output' }
                $output | Set-Content (Join-Path $runRoot "$example-$language-run.log") -Encoding UTF8
                $depsLog = Join-Path $runRoot "$example-$language-dependencies.log"
                & cmd /d /s /c "`"$devcmd`" -no_logo -arch=x64 -host_arch=x64 && dumpbin /nologo /dependents `"$exe`"" *> $depsLog
                if ($LASTEXITCODE -ne 0) { throw 'Cannot inspect executable dependencies' }
                $hasDll = (Get-Content $depsLog -Raw) -match 'wasmd_c_api\.dll'
                if ($hasDll -ne ($linkage -eq 'dynamic')) { throw 'Linkage mode verification failed' }
                Write-Host "$linkage $language $example passed: $output"
            }
        }
    }
    $exportsLog = Join-Path $outputRoot 'exports.log'
    & cmd /d /s /c "`"$devcmd`" -no_logo -arch=x64 -host_arch=x64 && dumpbin /nologo /exports `"$dll`"" *> $exportsLog
    if ($LASTEXITCODE -ne 0) { throw 'Cannot inspect DLL exports' }
    $actual = @([regex]::Matches((Get-Content $exportsLog -Raw), '\bwasmd_[a-z0-9_]+\b') | ForEach-Object Value | Where-Object { $_ -ne 'wasmd_c_api' } | Sort-Object -Unique)
    if ($expectedSymbols.Count -ne 18 -or (Compare-Object $expectedSymbols $actual)) { throw 'Export inventory mismatch' }
    Write-Host 'Windows x64 dynamic/static C11/C++17 gate passed; 18 exports matched'
} finally { Pop-Location }
