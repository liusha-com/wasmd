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
amd64=wasmd-x86_64-unknown-linux-musl.tar.gz
arm64=wasmd-aarch64-unknown-linux-musl.tar.gz
printf 'amd64 fixture\n' > "$work/dist/$amd64"
printf 'arm64 fixture\n' > "$work/dist/$arm64"
(cd "$work/dist" && sha256sum "$amd64" "$arm64" > SHA256SUMS)
verify() { bash "$root/scripts/verify-release.sh" "$work/dist" liusha-com/wasmd refs/tags/v0.2.0 0123456789012345678901234567890123456789; }
verify
for archive in "$amd64" "$arm64"; do
  [[ $(grep -Fc "attestation verify $archive " "$M26_CALLS") == 2 ]]
done
grep -q -- '--source-ref refs/tags/v0.2.0 --source-digest 0123456789012345678901234567890123456789' "$M26_CALLS"
grep -q -- '--signer-workflow liusha-com/wasmd/.github/workflows/release.yml' "$M26_CALLS"
grep -q -- '--predicate-type https://spdx.dev/Document/v2.3' "$M26_CALLS"
mv "$work/dist/$arm64" "$work/$arm64"
(cd "$work/dist" && sha256sum "$amd64" > SHA256SUMS)
if verify; then echo 'A single-architecture release was accepted' >&2; exit 1; fi
mv "$work/$arm64" "$work/dist/$arm64"
extra=wasmd-x86_64-pc-windows-msvc.tar.gz
printf 'unexpected archive\n' > "$work/dist/$extra"
(cd "$work/dist" && sha256sum *.tar.gz > SHA256SUMS)
if verify; then echo 'An unexpected archive was accepted' >&2; exit 1; fi
rm -- "$work/dist/$extra"
(cd "$work/dist" && sha256sum "$amd64" "$arm64" > SHA256SUMS)
export M26_VERIFY_FAIL=1
if verify; then echo 'Signature rejection was ignored' >&2; exit 1; fi
export M26_VERIFY_FAIL=0
printf 'tampered\n' >> "$work/dist/$arm64"
before=$(wc -l < "$M26_CALLS")
if verify; then echo 'Tampering was accepted' >&2; exit 1; fi
[[ $(wc -l < "$M26_CALLS") == "$before" ]]
printf 'invalid manifest\n' > "$work/dist/SHA256SUMS"
if verify; then echo 'Invalid manifest was accepted' >&2; exit 1; fi
echo 'PASS: exact Linux subjects, identity forwarding, verifier failure, tampered archive and malformed manifest (mock signature service).'
