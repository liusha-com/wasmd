#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib/acceptance.sh"
milestone_init '--core-spec-root --threads-spec-root --stress-rounds' "$@"
bash "$scripts/check-m22-1.sh" --checkpoint M22.2 --core-spec-root "$core" --threads-spec-root "$threads" --stress-rounds "$rounds"
