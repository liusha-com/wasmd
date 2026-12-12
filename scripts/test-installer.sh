#!/usr/bin/env bash
# Offline fixtures. Optional arguments: native binary and its final release archive.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/tools" "$work/release" "$work/stage" "$work/home"
export FIXTURE_RELEASE="$work/release" FIXTURE_CALLS="$work/calls"
export FIXTURE_ARCH=x86_64 FIXTURE_OS=Linux
export HOME="$work/home" SHELL=/bin/bash
export WASMD_INSTALL="$work/install space" WASMD_NO_MODIFY_PATH=1
unset WASMD_RELEASE_REPOSITORY
version=v0.2.0
(( $# <= 2 )) || { echo "Usage: $0 [NATIVE_BINARY [RELEASE_ARCHIVE]]" >&2; exit 2; }
if [[ -n ${1:-} ]]; then
  cp -- "$1" "$work/stage/wasmd"
  version="v$("$1" --version | awk '{print $2}')"
  FIXTURE_ARCH=$(uname -m)
else
  printf '#!/usr/bin/env bash\necho "wasmd %s"\n' "${version#v}" > "$work/stage/wasmd"
fi
export FIXTURE_VERSION="$version"
chmod +x "$work/stage/wasmd"
case "$FIXTURE_ARCH" in
  aarch64|arm64) target=aarch64-unknown-linux-musl ;;
  x86_64|amd64) target=x86_64-unknown-linux-musl ;;
  *) printf 'Unsupported test architecture: %s\n' "$FIXTURE_ARCH" >&2; exit 1 ;;
esac
archive="wasmd-$target.tar.gz"
package() {
  tar -czf "$FIXTURE_RELEASE/$archive" -C "$work/stage" .
  (cd "$FIXTURE_RELEASE" && sha256sum *.tar.gz > SHA256SUMS)
}
if [[ $# == 2 ]]; then
  cp -- "$2" "$FIXTURE_RELEASE/$archive"
  (cd "$FIXTURE_RELEASE" && sha256sum "$archive" > SHA256SUMS)
else
  package
fi
cat > "$work/tools/curl" <<'MOCK'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >> "$FIXTURE_CALLS"
[[ ${FIXTURE_DOWNLOAD_FAIL:-0} == 0 ]] || exit 22
output=''
while (( $# )); do
  case "$1" in
    --output) output=$2; shift 2 ;;
    https://*) url=$1; shift ;;
    *) shift ;;
  esac
done
case "$url" in
  */latest) printf 'https://github.com/liusha-com/wasmd/releases/tag/%s' "$FIXTURE_VERSION" ;;
  */download/"$FIXTURE_VERSION"/*) cp "$FIXTURE_RELEASE/${url##*/}" "$output" ;;
  *) exit 22 ;;
esac
MOCK
cat > "$work/tools/uname" <<'MOCK'
#!/usr/bin/env bash
case "$1" in -s) echo "$FIXTURE_OS" ;; -m) echo "$FIXTURE_ARCH" ;; *) exit 1 ;; esac
MOCK
chmod +x "$work/tools/"*
export PATH="$work/tools:$PATH"
pass_count=0
pass() { pass_count=$((pass_count + 1)); printf 'PASS: %s\n' "$1"; }
install_cli() { bash "$root/scripts/install.sh" "$@" > "$work/output" 2>&1 || { cat "$work/output"; return 1; }; }
reject() {
  local reason=$1
  shift
  if install_cli "$@"; then cat "$work/output"; echo "FAIL: accepted $reason" >&2; exit 1; fi
  [[ $(sha256sum "$WASMD_INSTALL/bin/wasmd") == "$installed_hash" ]]
  [[ -z $(find "$WASMD_INSTALL/bin" -maxdepth 1 -name '.wasmd-install.*' -print) ]]
  pass "$reason leaves existing binary intact and cleans staging"
}
install_cli
[[ $("$WASMD_INSTALL/bin/wasmd" --version) == "wasmd ${version#v}" ]]
cmp -- "$work/stage/wasmd" "$WASMD_INSTALL/bin/wasmd"
[[ ! -e $HOME/.bashrc && ! -e $HOME/.profile ]]
grep -q -- "/download/$version/$archive" "$FIXTURE_CALLS"
[[ $(grep -c '/releases/latest$' "$FIXTURE_CALLS") == 1 ]]
pass 'latest resolves once; native binary works; PATH opt-out respected'
installed_hash=$(sha256sum "$WASMD_INSTALL/bin/wasmd")
check_target() {
  local machine=$1 asset="wasmd-$2-unknown-linux-musl.tar.gz"
  : > "$FIXTURE_CALLS"
  FIXTURE_ARCH=$machine install_cli "$version"
  [[ $(wc -l < "$FIXTURE_CALLS") -eq 2 ]]
  grep -Fq -- "/releases/download/$version/$asset" "$FIXTURE_CALLS"
  grep -Fq -- "/releases/download/$version/SHA256SUMS" "$FIXTURE_CALLS"
  pass "$machine installs $asset from the pinned release"
}
if [[ $# == 0 ]]; then
  # Architecture-neutral shell fixtures exercise both official archive names.
  cp "$FIXTURE_RELEASE/$archive" "$FIXTURE_RELEASE/wasmd-aarch64-unknown-linux-musl.tar.gz"
  (cd "$FIXTURE_RELEASE" && sha256sum *.tar.gz > SHA256SUMS)
fi
if [[ $# == 0 || $target == x86_64-unknown-linux-musl ]]; then
  check_target x86_64 x86_64
  check_target amd64 x86_64
fi
if [[ $# == 0 || $target == aarch64-unknown-linux-musl ]]; then
  check_target aarch64 aarch64
  check_target arm64 aarch64
fi
printf 'bad archive' >> "$FIXTURE_RELEASE/$archive"
reject 'corrupt archive' "$version"
package
cat "$FIXTURE_RELEASE/SHA256SUMS" >> "$work/duplicate"
cat "$work/duplicate" >> "$FIXTURE_RELEASE/SHA256SUMS"
reject 'duplicate checksum' "$version"
printf 'invalid checksum\n' > "$FIXTURE_RELEASE/SHA256SUMS"
reject 'malformed checksum' "$version"
package
(cd "$FIXTURE_RELEASE" && sha256sum "$archive" | awk '{print $0 " extra"}' > SHA256SUMS)
reject 'extra checksum column' "$version"
(cd "$FIXTURE_RELEASE" && sha256sum --binary "$archive" > SHA256SUMS)
install_cli "$version"
pass 'binary-format checksum agrees with the CLI upgrader'
package
export FIXTURE_DOWNLOAD_FAIL=1
reject 'download failure' "$version"
unset FIXTURE_DOWNLOAD_FAIL
original_arch=$FIXTURE_ARCH
export FIXTURE_ARCH=riscv64
reject 'unsupported CPU' "$version"
export FIXTURE_ARCH=$original_arch FIXTURE_OS=Darwin
reject 'unsupported operating system' "$version"
export FIXTURE_OS=Linux
reject 'invalid tag' '../../other'
cp "$work/stage/wasmd" "$work/saved-binary"
rm "$work/stage/wasmd"
ln -s /bin/sh "$work/stage/wasmd"
package
reject 'symlink binary' "$version"
rm "$work/stage/wasmd"
printf '#!/bin/sh\nexit 1\n' > "$work/stage/wasmd"
package
reject 'non-runnable binary' "$version"
printf '#!/bin/sh\necho "wasmd 0.0.0"\n' > "$work/stage/wasmd"
package
reject 'mismatched binary version' "$version"
cp "$work/saved-binary" "$work/stage/wasmd"
package
export WASMD_NO_MODIFY_PATH=0
export WASMD_INSTALL="$work/quoted ' path \$(touch SHOULD_NOT_EXIST)"
install_cli "$version"
install_cli "$version"
[[ $(grep -c '^# Wasmd$' "$HOME/.bashrc") == 1 ]]
[[ $(grep -c '^# Wasmd$' "$HOME/.profile") == 1 ]]
[[ ! -e $HOME/.bash_profile ]]
bash -c 'source "$HOME/.bashrc"; [[ $(command -v wasmd) == "$WASMD_INSTALL/bin/wasmd" ]]'
[[ ! -e SHOULD_NOT_EXIST ]]
pass 'Bash PATH is idempotent, safely quoted, and does not shadow .profile'
export SHELL=/bin/zsh ZDOTDIR="$work/zsh"
mkdir "$ZDOTDIR"
install_cli "$version"
install_cli "$version"
[[ $(grep -c '^# Wasmd$' "$ZDOTDIR/.zshrc") == 1 ]]
pass 'Zsh respects ZDOTDIR without duplicate profile edits'
if [[ $# == 0 ]]; then
  FIXTURE_VERSION=v1.2.3-rc.1+build.5
  printf '#!/usr/bin/env bash\necho "wasmd %s"\n' "${FIXTURE_VERSION#v}" > "$work/stage/wasmd"
  package
  install_cli "$FIXTURE_VERSION"
  [[ $("$WASMD_INSTALL/bin/wasmd" --version) == "wasmd ${FIXTURE_VERSION#v}" ]]
  pass 'a different tagged version with pre-release and build metadata installs'
  FIXTURE_VERSION=$version
  cp "$work/saved-binary" "$work/stage/wasmd"
  package
fi
# Opt in only inside a disposable Linux container: this writes /usr/local/bin.
if [[ ${WASMD_TEST_SYSTEM_INSTALL:-0} == 1 ]]; then
  [[ $EUID == 0 && ! -e /usr/local/bin/wasmd ]]
  unset WASMD_INSTALL
  export WASMD_NO_MODIFY_PATH=0 HOME="$work/system-home" SHELL=/bin/bash
  mkdir -p "$HOME"
  install_cli "$version"
  [[ $(/usr/local/bin/wasmd --version) == "wasmd ${version#v}" ]]
  [[ $(stat -c %a /usr/local/bin/wasmd) == 755 ]]
  [[ ! -e $HOME/.bashrc && ! -e $HOME/.profile ]]
  install_cli "$version"
  [[ -z $(find /usr/local/bin -maxdepth 1 -name '.wasmd-install.*' -print) ]]
  rm /usr/local/bin/wasmd
  pass 'default system directory, executable permissions, atomic update, and no profile edits'
fi
printf '\n%s installer checks passed.\n' "$pass_count"
