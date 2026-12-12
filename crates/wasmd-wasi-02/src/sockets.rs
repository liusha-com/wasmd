//! Deny-by-default socket interface surface required by the WASI HTTP proxy world.

use wasmd::ComponentLinker;

use super::host_error;

pub(super) fn add_to_linker(linker: &mut ComponentLinker, version: &str) {
    let tcp = format!("wasi:sockets/tcp@{version}");
    for method in [
        "start-bind",
        "finish-bind",
        "start-connect",
        "finish-connect",
        "start-listen",
        "finish-listen",
        "accept",
        "local-address",
        "remote-address",
        "is-listening",
        "address-family",
        "set-listen-backlog-size",
        "keep-alive-enabled",
        "set-keep-alive-enabled",
        "keep-alive-idle-time",
        "set-keep-alive-idle-time",
        "keep-alive-interval",
        "set-keep-alive-interval",
        "keep-alive-count",
        "set-keep-alive-count",
        "hop-limit",
        "set-hop-limit",
        "receive-buffer-size",
        "set-receive-buffer-size",
        "send-buffer-size",
        "set-send-buffer-size",
        "subscribe",
        "shutdown",
    ] {
        define_denied(linker, &tcp, &format!("[method]tcp-socket.{method}"));
    }

    let udp = format!("wasi:sockets/udp@{version}");
    for method in [
        "start-bind",
        "finish-bind",
        "stream",
        "local-address",
        "remote-address",
        "address-family",
        "unicast-hop-limit",
        "set-unicast-hop-limit",
        "receive-buffer-size",
        "set-receive-buffer-size",
        "send-buffer-size",
        "set-send-buffer-size",
        "subscribe",
    ] {
        define_denied(linker, &udp, &format!("[method]udp-socket.{method}"));
    }
    for method in ["receive", "subscribe"] {
        define_denied(
            linker,
            &udp,
            &format!("[method]incoming-datagram-stream.{method}"),
        );
    }
    for method in ["check-send", "send", "subscribe"] {
        define_denied(
            linker,
            &udp,
            &format!("[method]outgoing-datagram-stream.{method}"),
        );
    }
}

fn define_denied(linker: &mut ComponentLinker, interface: &str, function: &str) {
    linker.define_instance_resource_func(interface, function, |_store, _host, _values| {
        Err(host_error(
            "WASI socket capability is unavailable in this context",
        ))
    });
}

/// Link the ungranted 0.3 surface. This does not enable TCP, UDP, or DNS.
pub(super) fn add_wasi_03_denied(linker: &mut ComponentLinker, version: &str) {
    let types = format!("wasi:sockets/types@{version}");
    for socket in ["tcp-socket", "udp-socket"] {
        linker.define_instance_func(&types, format!("[static]{socket}.create"), |_, _| {
            Ok(Some(access_denied()))
        });
    }
    linker.define_instance_func(
        format!("wasi:sockets/ip-name-lookup@{version}"),
        "resolve-addresses",
        |_, _| Ok(Some(access_denied())),
    );
    for (socket, methods) in [
        (
            "tcp-socket",
            &[
                "bind",
                "connect",
                "listen",
                "send",
                "receive",
                "get-local-address",
                "get-remote-address",
                "get-is-listening",
                "get-address-family",
                "set-listen-backlog-size",
                "get-keep-alive-enabled",
                "set-keep-alive-enabled",
                "get-keep-alive-idle-time",
                "set-keep-alive-idle-time",
                "get-keep-alive-interval",
                "set-keep-alive-interval",
                "get-keep-alive-count",
                "set-keep-alive-count",
                "get-hop-limit",
                "set-hop-limit",
                "get-receive-buffer-size",
                "set-receive-buffer-size",
                "get-send-buffer-size",
                "set-send-buffer-size",
            ][..],
        ),
        (
            "udp-socket",
            &[
                "bind",
                "connect",
                "disconnect",
                "send",
                "receive",
                "get-local-address",
                "get-remote-address",
                "get-address-family",
                "get-unicast-hop-limit",
                "set-unicast-hop-limit",
                "get-receive-buffer-size",
                "set-receive-buffer-size",
                "get-send-buffer-size",
                "set-send-buffer-size",
            ][..],
        ),
    ] {
        // Constructors never produce a socket. A forged/imported descriptor
        // cannot confer a network capability through any remaining method.
        for method in methods {
            define_denied(linker, &types, &format!("[method]{socket}.{method}"));
        }
    }
}

fn access_denied() -> super::CanonicalValue {
    super::CanonicalValue::Result {
        ok: false,
        payload: Some(Box::new(super::CanonicalValue::Variant {
            case: "access-denied".into(),
            payload: None,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ungranted_wasi_03_sockets_and_dns_return_typed_errors() {
        use wasmd::{CanonicalValue, Engine};
        let engine = Engine::default();
        let context = std::sync::Arc::new(super::super::Wasi02Ctx::builder().build().unwrap());
        let mut linker = ComponentLinker::new();
        super::super::add_wasi_03_to_linker(&mut linker, &context);
        for &version in super::super::WASI_03_SUPPORTED_VERSIONS {
            let source = format!(
                r#"(component
          (import "wasi:sockets/types@{version}" (instance $s
            (export "tcp-socket" (type $tcp (sub resource)))
            (export "udp-socket" (type $udp (sub resource)))
            {}
            (type $family (enum "ipv4" "ipv6")) (export "ip-address-family" (type $af (eq $family)))
            (export "[static]tcp-socket.create" (func (param "address-family" $af) (result (result (own $tcp) (error $error)))))
            (export "[static]udp-socket.create" (func (param "address-family" $af) (result (result (own $udp) (error $error)))))))
          (import "wasi:sockets/ip-name-lookup@{version}" (instance $dns
            (type $address (variant (case "ipv4" (tuple u8 u8 u8 u8)) (case "ipv6" (tuple u16 u16 u16 u16 u16 u16 u16 u16))))
            (export "ip-address" (type $ip (eq $address)))
            (type $e (variant (case "access-denied") (case "invalid-argument") (case "name-unresolvable")
                (case "temporary-resolver-failure") (case "permanent-resolver-failure") (case "other" (option string))))
            (export "error-code" (type $err (eq $e)))
            (export "resolve-addresses" (func async (param "name" string) (result (result (list $ip) (error $err)))))))
          (export "tcp" (func $s "[static]tcp-socket.create"))
          (export "udp" (func $s "[static]udp-socket.create"))
          (export "dns" (func $dns "resolve-addresses")))"#,
                super::super::contract_031::error_declarations("sockets", "0.3.3")
            );
            let component = engine
                .compile_component(wasmd_text::encode(&source).unwrap())
                .unwrap();
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &linker, &mut store)
                .unwrap();
            for family in ["ipv4", "ipv6"] {
                for method in ["tcp", "udp"] {
                    assert_eq!(
                        instance
                            .invoke(&mut store, method, &[CanonicalValue::Enum(family.into())])
                            .unwrap(),
                        Some(access_denied())
                    );
                }
            }
            assert_eq!(
                instance
                    .invoke(
                        &mut store,
                        "dns",
                        &[CanonicalValue::String("example.invalid".into())]
                    )
                    .unwrap(),
                Some(access_denied())
            );
        }
    }
}
