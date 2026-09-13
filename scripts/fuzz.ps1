param(
    [int]$Runs = 10000,
    [string[]]$Targets = @("binary_decode", "validator", "wat", "wast", "runtime")
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$userRoot = if ($IsWindows) { $env:USERPROFILE } else { $env:HOME }
$binarySuffix = if ($IsWindows) { ".exe" } else { "" }
$cargo = Join-Path $userRoot ".cargo/bin/cargo$binarySuffix"
$rustup = Join-Path $userRoot ".cargo/bin/rustup$binarySuffix"
if ($IsWindows) {
    docker build -f (Join-Path $root "Dockerfile.fuzz") -t wasmd-fuzz-tool $root
    if ($LASTEXITCODE -ne 0) { throw "fuzz tool image build failed" }
    foreach ($target in $Targets) {
        Write-Output "Fuzzing $target for $Runs runs in Linux/ASan"
        docker run --rm `
            --env RUSTUP_TOOLCHAIN=nightly `
            --mount "type=volume,source=wasmd-fuzz-rustup,target=/usr/local/rustup" `
            --mount "type=volume,source=wasmd-fuzz-cargo,target=/usr/local/cargo" `
            --mount "type=bind,source=$root,target=/work" `
            --workdir /work/fuzz `
            wasmd-fuzz-tool `
            cargo fuzz run $target -- "-runs=$Runs"
        if ($LASTEXITCODE -ne 0) { throw "fuzz target $target failed" }
    }
    exit 0
}
if (-not (& $rustup toolchain list | Select-String '^nightly')) {
    & $rustup toolchain install nightly --profile minimal
}
if (-not (Test-Path (Join-Path $userRoot ".cargo/bin/cargo-fuzz$binarySuffix"))) {
    & $cargo +nightly install cargo-fuzz --locked
    if ($LASTEXITCODE -ne 0) { throw "cargo-fuzz installation failed" }
}
Push-Location (Join-Path $root "fuzz")
try {
    foreach ($target in $Targets) {
        Write-Output "Fuzzing $target for $Runs runs"
        & $cargo +nightly fuzz run $target -- "-runs=$Runs"
        if ($LASTEXITCODE -ne 0) { throw "fuzz target $target failed" }
    }
} finally {
    Pop-Location
}
