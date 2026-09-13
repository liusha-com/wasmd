$ErrorActionPreference = "Stop"
$userRoot = if ($IsWindows) { $env:USERPROFILE } else { $env:HOME }
$binarySuffix = if ($IsWindows) { ".exe" } else { "" }
$cargo = Join-Path $userRoot ".cargo/bin/cargo$binarySuffix"
$rustup = Join-Path $userRoot ".cargo/bin/rustup$binarySuffix"
if (-not (& $rustup toolchain list | Select-String '^nightly')) {
    & $rustup toolchain install nightly --profile minimal
}
& $rustup component add miri --toolchain nightly
if ($LASTEXITCODE -ne 0) { throw "Miri component installation failed" }
& $cargo +nightly miri setup
$previousFlags = $env:MIRIFLAGS
try {
    $env:MIRIFLAGS = "-Zmiri-strict-provenance -Zmiri-symbolic-alignment-check"
    & $cargo +nightly miri test `
        -p wasmd-types `
        -p wasmd-binary `
        -p wasmd-validation
    if ($LASTEXITCODE -ne 0) { throw "Miri detected undefined behavior" }
} finally {
    $env:MIRIFLAGS = $previousFlags
}
