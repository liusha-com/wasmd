# M27.5 Continued Acceptance (2026-09-08)

M27.5 remains open. This round completed fixed-batch local calibration, difference minimization, and CI
configuration additions. No real GitHub Actions runs, required repository checks, or upstream reports were performed.

## Fixed plan and results

Protocol v2 changes instantiation from 1,000 measured iterations to 2,000 warmups and 20,000 measurements,
identically on both sides. After builds completed, A/A and base/head runs alternated for three rounds each,
21 pairs per round, totaling 126 pairs. No extra reruns were added, and the 15% regression threshold, 15% MAD
limit, and .05 family alpha were unchanged. Original v1 samples remain separate. The same Windows machine and
Rust 1.85.1 were used. Base: `c39bb63fac2368a2923c9a5791b558c5a0eaa3da`; head: a dirty workspace with cumulative
M21–M27 changes, so differences cannot be attributed entirely to M27.

| Order | Batch | Result |
| --- | --- | --- |
| 1 | A/A #1 | 7 metrics passed |
| 2 | base/head #1 | 7 metrics passed |
| 3 | A/A #2 | 7 metrics passed |
| 4 | base/head #2 | 7 metrics passed |
| 5 | A/A #3 | 7 metrics passed |
| 6 | base/head #3 | 5 passed; compile and HTTP inconclusive |

In the final round, compile had a paired ratio of 1.150135 and sign p=.5, providing insufficient evidence;
HTTP relative MAD=.154635 exceeded .15. Overall calibration is **inconclusive (policy exit code 2)**; citing only
the first five passing rounds is invalid. Instantiation passed all six rounds; reduced noise supports improvement
only for this local measurement window, not long-term stability. No false alarms in three A/A rounds does not
estimate a long-term false-positive rate. Existing thresholds remain while stable-runner data is pending.

Probe sources and both probes were rebuilt. CLI and lockfiles were unchanged, reusing previously verified files
with a new v2 build manifest. Old v1 manifests/evidence are preserved. Every collection round checks binary and manifest hashes.

## Differences and workflows

The minimized WAMR reproduction removes WASI: 10 matches and 2 differences across 12 mode/input combinations.
See the [difference record](M27_KNOWN_DIFFERENCES.md) for details and the unsent draft. Root cause and security impact remain unconfirmed.

Workflow additions require exact base/head SHAs for manual runs and add Windows/Linux interoperability matrices.
Failures are retained independently; known Windows differences are not exempted. These source changes do not mean CI has run.

Checks passed: Rust fmt, strict probe Clippy, 9 statistics/identity tests, 2 calibration-integrity tests,
2 interoperability classification tests, and actionlint 1.7.12. Calibration tests reject missing/duplicate batches
and contradictory exit codes and prevent later passes from overwriting earlier failures.

## Remaining closure requirements

- Further preplanned sampling on stable runners and disposition of compile/HTTP inconclusive results; no rerunning until green.
- Real PR base/head Actions and required repository checks. Local Git SSH can read the remote, but GitHub CLI/API
  authentication was unavailable, the browser was signed out, and the repository page returned 404. The cumulative workspace was not pushed.
- Authorization to send the WAMR upstream report, maintainer review, and a fix or explicit disposition. A draft is not a submitted report.

The independent evidence package `docs/acceptance/m27-5-calibration.zip` contains all 126 sample pairs, the plan,
manifests, 12 minimized reproductions, validation logs, and script copies. The old `m27-local-governance.zip` is unchanged.

Evidence package SHA-256: `3c14f8bf5b1bfbe81d3467a09f208620c290691587432b91f98ddf9ab820753c`.
Per-file archive hashes passed; offline recomputation of all six rounds matched saved results item by item.
