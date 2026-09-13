$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if ($IsWindows) {
    docker build -f (Join-Path $root "Dockerfile.fuzz") -t wasmd-fuzz-tool $root
    if ($LASTEXITCODE -ne 0) { throw "sanitizer tool image build failed" }
    docker run --rm `
        --env RUSTUP_TOOLCHAIN=nightly `
        --env 'RUSTFLAGS=-Zsanitizer=address' `
        --env 'RUSTDOCFLAGS=-Zsanitizer=address' `
        --mount "type=volume,source=wasmd-fuzz-rustup,target=/usr/local/rustup" `
        --mount "type=volume,source=wasmd-fuzz-cargo,target=/usr/local/cargo" `
        --mount "type=bind,source=$root,target=/work" `
        --workdir /work `
        wasmd-fuzz-tool `
        cargo test --workspace --all-features --target x86_64-unknown-linux-gnu
} else {
    $cargo = Join-Path $env:HOME ".cargo/bin/cargo"
    $previousRustFlags = $env:RUSTFLAGS
    $previousRustdocFlags = $env:RUSTDOCFLAGS
    try {
        $env:RUSTFLAGS = "-Zsanitizer=address"
        $env:RUSTDOCFLAGS = "-Zsanitizer=address"
        & $cargo +nightly test --workspace --all-features
    } finally {
        $env:RUSTFLAGS = $previousRustFlags
        $env:RUSTDOCFLAGS = $previousRustdocFlags
    }
}
if ($LASTEXITCODE -ne 0) { throw "AddressSanitizer test failed" }
