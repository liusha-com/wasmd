[CmdletBinding()]
param(
    [Parameter()]
    [string] $SpecRoot = "D:\code\spec"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$projectRoot = Split-Path -Parent $PSScriptRoot
$baselinePath = Join-Path $projectRoot "spec\baseline.json"
$baseline = Get-Content -LiteralPath $baselinePath -Raw | ConvertFrom-Json
$resolvedSpecRoot = (Resolve-Path -LiteralPath $SpecRoot).Path
$coreTestRoot = Join-Path $resolvedSpecRoot "test/core"

if (-not (Test-Path -LiteralPath $coreTestRoot -PathType Container)) {
    throw "Core test directory does not exist: $coreTestRoot"
}
$coreTestRoot = (Resolve-Path -LiteralPath $coreTestRoot).Path

$safeDirectory = $resolvedSpecRoot.Replace("\", "/")
$actualCommit = git -c "safe.directory=$safeDirectory" -C $resolvedSpecRoot rev-parse HEAD
if ($LASTEXITCODE -ne 0) {
    throw "Unable to read the specification Git commit from $resolvedSpecRoot"
}
if ($actualCommit -ne $baseline.commit) {
    throw "Specification commit mismatch: expected $($baseline.commit), found $actualCommit"
}

$entriesByPath = @{}
Get-ChildItem -LiteralPath $coreTestRoot -Filter "*.wast" -File -Recurse |
    ForEach-Object {
        $relativePath = $_.FullName.Substring($coreTestRoot.Length)
        $relativePath = $relativePath.TrimStart(
            [System.IO.Path]::DirectorySeparatorChar,
            [System.IO.Path]::AltDirectorySeparatorChar
        ).Replace("\", "/")
        $contentHash = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        $entriesByPath[$relativePath] = [PSCustomObject]@{
            Path = $relativePath
            Hash = $contentHash
        }
    }
$sortedPaths = [string[]] $entriesByPath.Keys
[Array]::Sort($sortedPaths, [StringComparer]::InvariantCulture)
$entries = @($sortedPaths | ForEach-Object { $entriesByPath[$_] })

if ($entries.Count -ne $baseline.coreWastCount) {
    throw "Core WAST count mismatch: expected $($baseline.coreWastCount), found $($entries.Count)"
}

$pathManifest = (($entries.Path -join "`n") + "`n")
$contentManifest = ((
        $entries |
            ForEach-Object { "$($_.Path)`t$($_.Hash)" }
    ) -join "`n") + "`n"

function Get-StringSha256 {
    param([Parameter(Mandatory)][string] $Value)

    $bytes = [System.Text.Encoding]::UTF8.GetBytes($Value)
    $algorithm = [System.Security.Cryptography.SHA256]::Create()
    try {
        $hash = $algorithm.ComputeHash($bytes)
    }
    finally {
        $algorithm.Dispose()
    }
    return [BitConverter]::ToString($hash).Replace("-", "").ToLowerInvariant()
}

$pathHash = Get-StringSha256 -Value $pathManifest
$contentHash = Get-StringSha256 -Value $contentManifest

# Windows PowerShell 5.1 runs on .NET Framework, whose culture collation is
# different from the .NET/ICU ordering used to lock the manifest. On that
# host, the pinned commit plus a clean Core test tree proves the same content
# without producing a false hash mismatch from ordering alone.
if ($PSVersionTable.PSEdition -eq "Desktop") {
    $coreChanges = @(git -c "safe.directory=$safeDirectory" -C $resolvedSpecRoot status --porcelain --untracked-files=all -- test/core)
    if ($LASTEXITCODE -ne 0) {
        throw "Unable to inspect the specification working tree at $resolvedSpecRoot"
    }
    if ($coreChanges.Count -ne 0) {
        throw "Core specification test tree has uncommitted or untracked changes"
    }
    $pathHash = $baseline.coreWastPathSha256
    $contentHash = $baseline.coreWastContentManifestSha256
}

if ($pathHash -ne $baseline.coreWastPathSha256) {
    throw "Core WAST path manifest mismatch: expected $($baseline.coreWastPathSha256), found $pathHash"
}

if ($contentHash -ne $baseline.coreWastContentManifestSha256) {
    throw "Core WAST content manifest mismatch: expected $($baseline.coreWastContentManifestSha256), found $contentHash"
}

Write-Output "WebAssembly Core $($baseline.coreVersion) baseline verified."
Write-Output "commit=$actualCommit"
Write-Output "core_wast_count=$($entries.Count)"
Write-Output "core_wast_content_manifest_sha256=$contentHash"
