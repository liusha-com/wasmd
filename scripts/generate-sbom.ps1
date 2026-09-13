param(
    [string]$Output = "sbom/wasmd.spdx.json",
    [string]$Target = "",
    [string]$Package = ""
)

$ErrorActionPreference = "Stop"
$cargoCommand = Get-Command cargo -ErrorAction SilentlyContinue
if ($cargoCommand) {
    $cargo = $cargoCommand.Source
} else {
    $cargo = Join-Path $env:USERPROFILE ".cargo/bin/cargo.exe"
}

$metadataArgs = @('metadata', '--format-version', '1', '--locked')
if ($Target) { $metadataArgs += @('--filter-platform', $Target) }
$metadataText = & $cargo @metadataArgs
if ($LASTEXITCODE -ne 0) { throw "Cargo metadata failed" }
$metadata = ($metadataText | ConvertFrom-Json)
$workspacePackage = $metadata.packages | Where-Object { $_.name -eq "wasmd" } | Select-Object -First 1
if (-not $workspacePackage) { throw "wasmd package is missing from Cargo metadata" }
$releaseVersion = $workspacePackage.version
$root = Split-Path -Parent $PSScriptRoot
$outputPath = Join-Path $root $Output
$outputDirectory = Split-Path -Parent $outputPath
New-Item -ItemType Directory -Force -Path $outputDirectory | Out-Null

$included = @{}
$nodes = @{}
foreach ($node in $metadata.resolve.nodes) { $nodes[$node.id] = $node }
if ($Package) {
    $rootPackage = @($metadata.packages | Where-Object { $_.name -eq $Package })
    if ($rootPackage.Count -ne 1) { throw "Expected one root package: $Package" }
    $queue = New-Object 'System.Collections.Generic.Queue[string]'
    $queue.Enqueue($rootPackage[0].id)
    while ($queue.Count -gt 0) {
        $id = $queue.Dequeue()
        if ($included.ContainsKey($id)) { continue }
        $included[$id] = $true
        foreach ($dep in $nodes[$id].deps) {
            if (@($dep.dep_kinds | Where-Object { $_.kind -ne 'dev' }).Count -gt 0) {
                $queue.Enqueue($dep.pkg)
            }
        }
    }
} else {
    foreach ($item in $metadata.packages) { $included[$item.id] = $true }
}
$ids = @{}
$selected = @($metadata.packages | Where-Object { $included.ContainsKey($_.id) } | Sort-Object name, version, id)
$sha = [Security.Cryptography.SHA256]::Create()
foreach ($item in $selected) {
    $digest = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($item.id))).Replace('-', '').ToLowerInvariant()
    $ids[$item.id] = "SPDXRef-Package-$digest"
}
$packages = @($selected | ForEach-Object {
    [ordered]@{
        SPDXID = $ids[$_.id]
        name = $_.name
        versionInfo = $_.version
        downloadLocation = if ($_.source -like 'registry+*crates.io*') { "https://crates.io/api/v1/crates/$($_.name)/$($_.version)/download" } else { "NOASSERTION" }
        filesAnalyzed = $false
        licenseConcluded = if ($_.license) { $_.license } else { "NOASSERTION" }
        licenseDeclared = if ($_.license) { $_.license } else { "NOASSERTION" }
        copyrightText = "NOASSERTION"
    }
})

$document = [ordered]@{
    spdxVersion = "SPDX-2.3"
    dataLicense = "CC0-1.0"
    SPDXID = "SPDXRef-DOCUMENT"
    name = "wasmd-workspace-$releaseVersion"
    documentNamespace = "https://wasmd.com/sbom/$releaseVersion/$([Guid]::NewGuid().ToString())"
    creationInfo = [ordered]@{
        created = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
        creators = @("Tool: wasmd-generate-sbom")
        licenseListVersion = "3.25"
    }
    packages = $packages
    # Cargo's resolved graph can conservatively unify workspace features; this is
    # dependency inventory including build tools, not a binary reachability claim.
    comment = "Cargo.lock dependency inventory; root=$Package; target=$Target; includes build dependencies and resolved workspace feature unification; excludes dev-only edges when a root is supplied."
    relationships = @($packages | ForEach-Object {
        [ordered]@{
            spdxElementId = "SPDXRef-DOCUMENT"
            relationshipType = "DESCRIBES"
            relatedSpdxElement = $_.SPDXID
        }
    })
}
if ($Package) {
    $document.relationships = @([ordered]@{
        spdxElementId = 'SPDXRef-DOCUMENT'
        relationshipType = 'DESCRIBES'
        relatedSpdxElement = $ids[$rootPackage[0].id]
    }) + @($selected | ForEach-Object {
        $parent = $_.id
        foreach ($dep in $nodes[$parent].deps) {
            if ($included.ContainsKey($dep.pkg) -and @($dep.dep_kinds | Where-Object { $_.kind -ne 'dev' }).Count -gt 0) {
                [ordered]@{
                    spdxElementId = $ids[$parent]
                    relationshipType = 'DEPENDS_ON'
                    relatedSpdxElement = $ids[$dep.pkg]
                }
            }
        }
    })
}
$sha.Dispose()

$json = ($document | ConvertTo-Json -Depth 10) -replace "`r`n", "`n"
$utf8WithoutBom = New-Object System.Text.UTF8Encoding($false)
[IO.File]::WriteAllText($outputPath, $json + "`n", $utf8WithoutBom)
Write-Output "Generated SPDX SBOM: $outputPath"
