param(
    [string]$Output = "target/m11-reproducible.md"
)

$ErrorActionPreference = "Stop"
$root = [IO.Path]::GetFullPath((Split-Path -Parent $PSScriptRoot))
$targetRoot = [IO.Path]::GetFullPath((Join-Path $root "target"))
$cargo = Join-Path $env:USERPROFILE ".cargo/bin/cargo.exe"
$isWindowsHost = $env:OS -eq "Windows_NT"
$suffix = if ($isWindowsHost) { ".exe" } else { "" }
$previousEpoch = $env:SOURCE_DATE_EPOCH
$previousIncremental = $env:CARGO_INCREMENTAL
$previousRustFlags = $env:RUSTFLAGS
$env:SOURCE_DATE_EPOCH = "1787616000"
$env:CARGO_INCREMENTAL = "0"
if ($isWindowsHost) {
    $env:RUSTFLAGS = (($previousRustFlags, "-C link-arg=/Brepro") -join " ").Trim()
}

function Reset-ReproDirectory([string]$Path) {
    $resolved = [IO.Path]::GetFullPath($Path)
    $prefix = $targetRoot.TrimEnd([IO.Path]::DirectorySeparatorChar) + [IO.Path]::DirectorySeparatorChar + "repro-"
    if (-not $resolved.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
        throw "refusing to remove non-repro directory: $resolved"
    }
    if (Test-Path -LiteralPath $resolved) { Remove-Item -LiteralPath $resolved -Recurse -Force }
}

function New-ReproArchive([string]$BuildRoot, [string]$ArchivePath) {
    Add-Type -AssemblyName System.IO.Compression
    if (Test-Path -LiteralPath $ArchivePath) { Remove-Item -LiteralPath $ArchivePath -Force }
    $stream = [IO.File]::Open($ArchivePath, [IO.FileMode]::CreateNew)
    try {
        $archive = [IO.Compression.ZipArchive]::new($stream, [IO.Compression.ZipArchiveMode]::Create)
        try {
            $files = [ordered]@{
                "bin/wasmd$suffix" = (Join-Path $BuildRoot "release/wasmd$suffix")
                "LICENSE" = (Join-Path $root "LICENSE")
                "spec/wasi-02-inventory.json" = (Join-Path $root "spec/wasi-02-inventory.json")
                "sbom/wasmd.spdx.json" = (Join-Path $root "sbom/wasmd.spdx.json")
            }
            foreach ($entryName in $files.Keys) {
                $entry = $archive.CreateEntry($entryName, [IO.Compression.CompressionLevel]::Optimal)
                $entry.LastWriteTime = [DateTimeOffset]::new(2026, 8, 25, 0, 0, 0, [TimeSpan]::Zero)
                $input = [IO.File]::OpenRead($files[$entryName])
                $output = $entry.Open()
                try { $input.CopyTo($output) } finally { $output.Dispose(); $input.Dispose() }
            }
        } finally { $archive.Dispose() }
    } finally { $stream.Dispose() }
}

try {
    & (Join-Path $PSScriptRoot "generate-sbom.ps1")
    $builds = @("repro-a", "repro-b")
    foreach ($name in $builds) {
        $directory = Join-Path $targetRoot $name
        Reset-ReproDirectory $directory
        & $cargo build --locked --release -p wasmd-cli --target-dir $directory
        if ($LASTEXITCODE -ne 0) { throw "release build $name failed" }
    }
    $rows = @()
    foreach ($binary in @("wasmd$suffix")) {
        $first = (Get-FileHash (Join-Path $targetRoot "repro-a/release/$binary") -Algorithm SHA256).Hash.ToLowerInvariant()
        $second = (Get-FileHash (Join-Path $targetRoot "repro-b/release/$binary") -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($first -ne $second) { throw "non-reproducible binary: $binary" }
        $rows += "| $binary | $first | matched |"
    }
    $archiveA = Join-Path $targetRoot "wasmd-release-a.zip"
    $archiveB = Join-Path $targetRoot "wasmd-release-b.zip"
    New-ReproArchive (Join-Path $targetRoot "repro-a") $archiveA
    New-ReproArchive (Join-Path $targetRoot "repro-b") $archiveB
    $archiveHashA = (Get-FileHash $archiveA -Algorithm SHA256).Hash.ToLowerInvariant()
    $archiveHashB = (Get-FileHash $archiveB -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($archiveHashA -ne $archiveHashB) { throw "release archives are not reproducible" }
    $report = @"
# Wasmd reproducible build report

Two clean, locked release builds used `SOURCE_DATE_EPOCH=$($env:SOURCE_DATE_EPOCH)` and `CARGO_INCREMENTAL=0`.

| Artifact | SHA-256 | Result |
|---|---|---|
$($rows -join "`n")
| wasmd-release.zip | $archiveHashA | matched |
"@
    $reportPath = Join-Path $root $Output
    $report | Set-Content -LiteralPath $reportPath -Encoding utf8
    Write-Output $report
} finally {
    $env:SOURCE_DATE_EPOCH = $previousEpoch
    $env:CARGO_INCREMENTAL = $previousIncremental
    $env:RUSTFLAGS = $previousRustFlags
}
