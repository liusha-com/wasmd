# M26 Security Response Drill

The local drill on 2026-09-07 used synthetic archives and a mock signature verification service. No real
vulnerability was reported, and no emails, public advisories, release withdrawals, or maintainer contacts occurred.

## Scenario and execution

Scenario: a user reports modified download bytes or a signature originating outside the expected release workflow.
Run `bash scripts/test-release-verifier.sh`:

1. The synthetic archive passes full hash verification; provenance and SBOM verification both receive the expected
   repository, workflow, tag, and full commit arguments.
2. A simulated signature-service rejection makes the verifier exit nonzero.
3. Appended bytes fail checksum verification before any signature-service call.
4. Noncanonical manifests are rejected without executing their contents or reading arbitrary paths they contain.

These results demonstrate only local rejection and parameter forwarding; real signature services, download channels, and identity trust were not involved.

## Maintainer drill runbook (pending execution)

- The recipient verifies the private contact channel in SECURITY.md, acknowledges without exploit details, and
  records actual timing against the three-business-day response target. This local document is not evidence of maintainer contact.
- The triage owner collects version, platform, archive digest, signature bundle, expected commit, and minimal
  reproduction. Within the seven-business-day target, classify build, distribution, or consumer-verification issues
  and first restrict recommended entry points for risky releases.
- The remediation owner reproduces in isolation and reduces the issue to a test, then runs affected architectures, resource gates, and fuzzing.
- The release owner generates new candidate artifacts and attestations; another maintainer independently verifies
  identity and digests. If withdrawal is necessary, preserve old digests and audit evidence and obtain explicit release authorization before acting.
- The disclosure owner coordinates timing, affected versions, mitigations, and migration notes, then archives actual response times and improvements.

Final records must include participants, timelines, actual commands/run links, remediation PRs, independent
verification results, and sign-off. Participant drills, measured response SLAs, and release withdrawal remain incomplete.
