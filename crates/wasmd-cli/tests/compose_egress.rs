//! Exercise the grants in real command children launched by the Compose supervisor.
use std::{fs, net::TcpListener, process::Command};

// Self-signed test root. Only the public certificate is needed to load the bundle.
const CA: &str = "-----BEGIN CERTIFICATE-----
MIIBOjCB4qADAgECAgkA2dkXWqxDCKgwCgYIKoZIzj0EAwIwGDEWMBQGA1UEAxMN
V2FzbWQgVGVzdCBDQTAgFw0yNTAxMDEwMDAwMDBaGA8yMTI1MDEwMTAwMDAwMFow
GDEWMBQGA1UEAxMNV2FzbWQgVGVzdCBDQTBZMBMGByqGSM49AgEGCCqGSM49AwEH
A0IABGbN9+Q1kqX6Iq4tRtX7aRjJ4ntaUVOIKqM9QHZAIZVaD7gPMEAI+LalY4ns
Xn4xeE9lViJEbP0eubwUFEoUHz+jEzARMA8GA1UdEwEB/wQFMAMBAf8wCgYIKoZI
zj0EAwIDRwAwRAIgNPffJsFT3fCVejU+9ovowa50bd0jbFkBB5SP+K0+XngCICBa
952BqbRgHcOKiAvla1iIfoog8BlFdexp08370P81
-----END CERTIFICATE-----
";

fn guest(port: u16, expected_errno: u32) -> Vec<u8> {
    wasmd_text::encode(&format!(r#"(module
      (import "wasmd_net_v1" "tcp_connect" (func $tcp (param i32 i32 i32 i32 i32) (result i32)))
      (import "wasmd_net_v1" "dns_resolve" (func $dns (param i32 i32 i32 i32 i32 i32) (result i32)))
      (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
      (memory (export "memory") 1)
      (data (i32.const 0) "127.0.0.1localhostok\0a")
      (func $check (param i32)
        (if (i32.ne (local.get 0) (i32.const {expected_errno})) (then unreachable)))
      (func (export "_start")
        ;; A raw TCP grant permits the connection to the listener.
        i32.const 0 i32.const 9 i32.const {port} i32.const 3000 i32.const 32 call $tcp call $check
        ;; Only the TLS grant permits resolving this distinct endpoint.
        i32.const 0 i32.const 9 i32.const 443 i32.const 128 i32.const 512 i32.const 36 call $dns call $check
        ;; No connection grant names localhost, so resolution requires allow_dns.
        i32.const 9 i32.const 9 i32.const 1 i32.const 128 i32.const 512 i32.const 36 call $dns call $check
        (i32.store (i32.const 40) (i32.const 18))
        (i32.store (i32.const 44) (i32.const 3))
        i32.const 1 i32.const 40 i32.const 1 i32.const 48 call $write drop))"#)).unwrap()
}

#[test]
fn compose_forwards_only_the_services_own_grants_and_resolves_ca_from_manifest() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    fs::write(project.join("allowed.wasm"), guest(port, 0)).unwrap();
    fs::write(project.join("denied.wasm"), guest(port, 76)).unwrap();
    let bundle = project.join("test root.pem");
    fs::write(&bundle, CA).unwrap();
    fs::write(
        project.join("wasmd.yaml"),
        r"services:
  allowed:
    source: allowed.wasm
    allow_tcp: ['unused.invalid:80', '127.0.0.1:${WASMD_TEST_PORT}']
    allow_tls: ['${WASMD_TEST_TLS}', 'unused.invalid:443']
    allow_dns: ['unused.invalid', '${WASMD_TEST_DNS}']
    tls_ca: '${WASMD_TEST_CA}'
    args: ['--guest-option']
  denied:
    source: denied.wasm
",
    )
    .unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .current_dir(root.path())
            .env("WASMD_CONFIG", root.path().join("home"))
            .env("WASMD_TEST_PORT", port.to_string())
            .env("WASMD_TEST_TLS", "127.0.0.1:443")
            .env("WASMD_TEST_DNS", "localhost")
            .env("WASMD_TEST_CA", "test root.pem")
            .args(["compose", "-f", "project/wasmd.yaml", "up"])
            .output()
            .unwrap()
    };
    let output = run();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("allowed | ok"), "{stdout}");
    assert!(stdout.contains("denied | ok"), "{stdout}");

    // A silently dropped --tls-ca would let this second invocation succeed.
    fs::write(&bundle, "empty trust store").unwrap();
    let output = run();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && stderr.contains("no usable TLS trust anchors"),
        "{stderr}"
    );
}
