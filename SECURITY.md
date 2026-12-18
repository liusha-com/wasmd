# Security policy

## Supported versions

The latest stable Wasmd release receives security fixes. Older major versions and development snapshots are unsupported.

## Reporting a vulnerability

Use the private security contact published on `https://wasmd.com`. Until that channel is available, contact a maintainer privately and do not open a public issue containing exploit details, credentials or sensitive workloads. Include the affected version, platform, smallest reproducer, impact and any known mitigation.

We aim to acknowledge a report within 3 business days, provide an initial assessment within 7 business days, and coordinate disclosure after a fix is available. These are response targets, not a warranty.

## Security boundary

Wasmd treats WebAssembly bytes, WAT/WAST text, cache files, guest memory and WASI paths as untrusted. Decoder and validator limits, capability-based WASI and runtime resource budgets are part of the boundary. A host application that grants directories, environment variables, host functions or network imports is explicitly extending that boundary and remains responsible for those capabilities.

Wasmd denies outbound network access by default for Preview 1 modules and
Preview 2 and 3 components. Guest network permissions and the HTTP listener
on the host are independent. In 0.5.1, `wasmd run` can detect a WASI HTTP or
Wasmd SDK handler and listen on all IPv4 interfaces.
Use an explicit loopback address for a local service. Keep the Wasmd state
directory and control tokens outside guest mounts. See the
[Linux deployment guide](docs/production.md) for operational controls.

Component Model and WASI 0.2 and 0.3 support do not extend the scope of the
historical 1.0 security claim.

## Hardening and release verification

The M26 development hardening gates and their explicit coverage limits are described in
[M26 hardening](docs/M26_HARDENING.md). Release archives must pass both checksum and
attestation verification against a trusted repository, workflow, tag and source commit;
see `scripts/verify-release.sh`. Checksums alone do not establish publisher identity.

[The response exercise](docs/M26_SECURITY_DRILL.md) distinguishes locally tested rejection
paths from the maintainer response drill still requiring participants and sign-off.
