#!/usr/bin/env bash
# Expected repository, tag and commit must come from the consumer's trusted channel.
set -euo pipefail
directory=${1:?release directory required}
repository=${2:?expected owner/repository required}
reference=${3:?expected refs/tags/version required}
commit=${4:?expected source commit required}
[[ $repository =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ && $reference == refs/tags/* && $commit =~ ^[0-9a-f]{40}$ ]] || exit 2
cd "$directory"
[[ -s SHA256SUMS ]] || exit 2
# Only the flat published Wasmd archive names may appear in the manifest.
while IFS= read -r line || [[ -n $line ]]; do
  [[ $line =~ ^[0-9a-f]{64}\ \ wasmd-[A-Za-z0-9_-]+\.tar\.gz$ ]] || exit 2
done < SHA256SUMS
shopt -s nullglob
archives=(*.tar.gz)
(( ${#archives[@]} > 0 )) || exit 2
# The v0.1 releases also contained binaries for other operating systems.
if [[ $reference != refs/tags/v0.1.* ]]; then
  if (( ${#archives[@]} != 2 )) || [[ ! -f wasmd-x86_64-unknown-linux-musl.tar.gz ||
                                      ! -f wasmd-aarch64-unknown-linux-musl.tar.gz ]]; then
    echo 'Expected one amd64 and one arm64 Linux musl archive.' >&2
    exit 2
  fi
fi
sha256sum --check --strict SHA256SUMS
for archive in "${archives[@]}"; do
  # Reject extra archives not represented in the signed-subject verification set.
  [[ $(grep -Fc "  $archive" SHA256SUMS) == 1 ]] || exit 2
  gh attestation verify "$archive" --repo "$repository" \
    --signer-workflow "$repository/.github/workflows/release.yml" \
    --source-ref "$reference" --source-digest "$commit"
  gh attestation verify "$archive" --repo "$repository" \
    --signer-workflow "$repository/.github/workflows/release.yml" \
    --source-ref "$reference" --source-digest "$commit" \
    --predicate-type https://spdx.dev/Document/v2.3
done
