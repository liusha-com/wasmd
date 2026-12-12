#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/milestones.sh"
checkout="$project_root/target/wasi-testsuite-$wasi_preview1_revision"
report="$project_root/target/m14-8-wasi-preview1.md"
while (( $# )); do
    case $1 in
        -Checkout|--checkout) require_value "$@"; checkout=$2 ;;
        -Report|--report) require_value "$@"; report=$2 ;;
        -h|--help) echo "Usage: $0 [--checkout DIR] [--report FILE]"; exit 0 ;;
        *) die "Unknown argument: $1" ;;
    esac
    shift 2
done
mkdir -p -- "$(dirname -- "$checkout")" "$(dirname -- "$report")"
if [[ ! -e $checkout/.git ]]; then
    git clone --filter=blob:none --no-checkout https://github.com/WebAssembly/wasi-testsuite.git "$checkout"
fi
if ! git -C "$checkout" cat-file -e "$wasi_preview1_revision^{commit}" 2>/dev/null; then
    git -C "$checkout" fetch --depth 1 origin "$wasi_preview1_revision"
fi
git -C "$checkout" checkout --detach "$wasi_preview1_revision"
[[ $(git -C "$checkout" rev-parse HEAD) == "$wasi_preview1_revision" ]] || die "wasi-testsuite revision mismatch"
cargo run --quiet --locked --manifest-path "$project_root/Cargo.toml" -p wasmd-cli -- \
    test-wasi "$checkout/tests" --revision "$wasi_preview1_revision" --report "$report"
printf 'Report: %s\n' "$report"
