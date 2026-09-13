#!/usr/bin/env bash
# Local security exercise: hash tampering and identity forwarding. No real signing.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/bin" "$work/dist"
export M26_CALLS="$work/calls"
cat > "$work/bin/gh" <<'MOCK'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "$M26_CALLS"
[[ ${M26_VERIFY_FAIL:-0} == 0 ]]
MOCK
chmod +x "$work/bin/gh"
export PATH="$work/bin:$PATH"
printf 'exercise artifact\n' > "$work/dist/wasmd-test.tar.gz"
(cd "$work/dist" && sha256sum wasmd-test.tar.gz > SHA256SUMS)
verify() { bash "$root/scripts/verify-release.sh" "$work/dist" fengmao/wasmd refs/tags/v1.0.0 0123456789012345678901234567890123456789; }
verify
[[ $(wc -l < "$M26_CALLS") == 2 ]]
grep -q -- '--source-ref refs/tags/v1.0.0 --source-digest 0123456789012345678901234567890123456789' "$M26_CALLS"
grep -q -- '--signer-workflow fengmao/wasmd/.github/workflows/release.yml' "$M26_CALLS"
grep -q -- '--predicate-type https://spdx.dev/Document/v2.3' "$M26_CALLS"
export M26_VERIFY_FAIL=1
if verify; then echo 'Signature rejection was ignored' >&2; exit 1; fi
export M26_VERIFY_FAIL=0
printf 'tampered\n' >> "$work/dist/wasmd-test.tar.gz"
before=$(wc -l < "$M26_CALLS")
if verify; then echo 'Tampering was accepted' >&2; exit 1; fi
[[ $(wc -l < "$M26_CALLS") == "$before" ]]
printf 'invalid manifest\n' > "$work/dist/SHA256SUMS"
if verify; then echo 'Invalid manifest was accepted' >&2; exit 1; fi
echo 'PASS: identity forwarding, verifier failure, tampered archive and malformed manifest (mock signature service).'
