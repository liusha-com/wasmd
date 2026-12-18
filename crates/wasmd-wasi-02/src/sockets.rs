//! Capability-gated client sockets shared by the 0.2 and 0.3 hosts.

mod address;
mod preview3;
mod transport;

use std::net::{IpAddr, Shutdown};
use std::sync::{Arc, Mutex};

use super::{
    InputStream, OutputStream, OutputTarget, PollSource, Pollable, Wasi02Ctx, host_error,
    lock_result, ok,
};
use transport::error_code;
pub(super) use transport::{Connection, Network, RETRY, Tcp};
use wasmd::{CanonicalValue as Value, ComponentLinker};

#[derive(Clone, Copy)]
enum Version {
    V2,
    V3,
}

impl Version {
    fn error(self, code: &str) -> Value {
        let payload = match self {
            Self::V2 => Value::Enum(code.into()),
            Self::V3 => Value::Variant {
                case: code.into(),
                payload: None,
            },
        };
        Value::Result {
            ok: false,
            payload: Some(Box::new(payload)),
        }
    }
}

fn add_tcp(linker: &mut ComponentLinker, context: &Wasi02Ctx, version: &str, api: Version) {
    let (tcp, creator, create, prefix) = match api {
        Version::V2 => (
            format!("wasi:sockets/tcp@{version}"),
            format!("wasi:sockets/tcp-create-socket@{version}"),
            "create-tcp-socket",
            "",
        ),
        Version::V3 => (
            format!("wasi:sockets/types@{version}"),
            format!("wasi:sockets/types@{version}"),
            "[static]tcp-socket.create",
            "get-",
        ),
    };
    let network = Arc::clone(&context.network);
    linker.define_instance_resource_func(creator, create, move |_, host, values| {
        if !network.enabled() {
            return Ok(Some(api.error("access-denied")));
        }
        let [Value::Enum(family)] = values else {
            return Err(host_error("expected TCP address family"));
        };
        if !matches!(family.as_str(), "ipv4" | "ipv6") {
            return Ok(Some(api.error("invalid-argument")));
        }
        let socket = Arc::new(Mutex::new(Tcp::new(family == "ipv6")));
        Ok(Some(ok(Some(host.new_owned_result_payload(socket)?))))
    });
    for method in [
        "address-family",
        "local-address",
        "remote-address",
        "is-listening",
    ] {
        linker.define_instance_resource_func(
            &tcp,
            format!("[method]tcp-socket.{prefix}{method}"),
            move |_, host, values| {
                let [socket] = values else {
                    return Err(host_error("expected TCP socket"));
                };
                let socket = host.resource::<Mutex<Tcp>>(socket)?;
                let socket = lock_result(&socket)?;
                match method {
                    "address-family" => Ok(Some(Value::Enum(
                        if socket.ipv6 { "ipv6" } else { "ipv4" }.into(),
                    ))),
                    "is-listening" => Ok(Some(Value::Bool(false))),
                    _ => {
                        let Some(connection) = socket.connection() else {
                            return Ok(Some(api.error("invalid-state")));
                        };
                        let address = if method == "local-address" {
                            connection.stream.local_addr()
                        } else {
                            connection.stream.peer_addr()
                        };
                        Ok(Some(address.map_or_else(
                            |e| api.error(error_code(&e)),
                            |address| ok(Some(address::encode(address))),
                        )))
                    }
                }
            },
        );
    }
    add_socket_options(linker, &tcp, prefix, api);
}

fn add_socket_options(linker: &mut ComponentLinker, tcp: &str, prefix: &str, api: Version) {
    for option in [
        "keep-alive-enabled",
        "keep-alive-idle-time",
        "keep-alive-interval",
        "keep-alive-count",
        "hop-limit",
        "receive-buffer-size",
        "send-buffer-size",
    ] {
        for action in [prefix, "set-"] {
            linker.define_instance_resource_func(
                tcp,
                format!("[method]tcp-socket.{action}{option}"),
                move |_, host, values| {
                    let [socket, ..] = values else {
                        return Err(host_error("expected TCP socket"));
                    };
                    host.resource::<Mutex<Tcp>>(socket)?;
                    Ok(Some(api.error("not-supported")))
                },
            );
        }
    }
    let denied: &[&str] = match api {
        Version::V2 => &[
            "start-bind",
            "finish-bind",
            "start-listen",
            "finish-listen",
            "accept",
            "set-listen-backlog-size",
        ],
        Version::V3 => &["bind", "listen", "set-listen-backlog-size"],
    };
    for method in denied {
        linker.define_instance_resource_func(
            tcp,
            format!("[method]tcp-socket.{method}"),
            move |_, host, values| {
                let [socket, rest @ ..] = values else {
                    return Err(host_error("expected TCP socket"));
                };
                host.resource::<Mutex<Tcp>>(socket)?;
                if let ("start-bind", [network, ..]) = (*method, rest) {
                    host.resource::<Network>(network)?;
                }
                Ok(Some(api.error("access-denied")))
            },
        );
    }
}

type Addresses = Mutex<std::collections::VecDeque<IpAddr>>;

fn add_network(linker: &mut ComponentLinker, context: &Wasi02Ctx, version: &str) {
    let network = Arc::clone(&context.network);
    linker.define_instance_resource_func(
        format!("wasi:sockets/network@{version}"),
        "network-error-code",
        |_, host, values| {
            let [error] = values else {
                return Err(host_error("expected I/O error"));
            };
            host.resource::<super::IoError>(error)?;
            Ok(Some(Value::Option(None)))
        },
    );
    linker.define_instance_resource_func(
        format!("wasi:sockets/instance-network@{version}"),
        "instance-network",
        move |_, host, _| host.new_owned_result(Arc::clone(&network)).map(Some),
    );
    let dns = format!("wasi:sockets/ip-name-lookup@{version}");
    let network = Arc::clone(&context.network);
    linker.define_instance_resource_func(&dns, "resolve-addresses", move |_, host, values| {
        let [handle, Value::String(name)] = values else {
            return Err(host_error("expected network and hostname"));
        };
        if !Arc::ptr_eq(&network, &host.resource::<Network>(handle)?) {
            return Ok(Some(Version::V2.error("access-denied")));
        }
        let Some(addresses) = network.lookup(name) else {
            return Ok(Some(Version::V2.error("access-denied")));
        };
        let stream = Arc::new(Addresses::new(addresses.iter().copied().collect()));
        Ok(Some(ok(Some(host.new_owned_result_payload(stream)?))))
    });
    linker.define_instance_resource_func(
        &dns,
        "[method]resolve-address-stream.resolve-next-address",
        |_, host, values| {
            let [stream] = values else {
                return Err(host_error("expected resolver stream"));
            };
            let stream = host.resource::<Addresses>(stream)?;
            let next = lock_result(&stream)?
                .pop_front()
                .map(address::ip)
                .map(Box::new);
            Ok(Some(ok(Some(Value::Option(next)))))
        },
    );
    linker.define_instance_resource_func(
        &dns,
        "[method]resolve-address-stream.subscribe",
        |_, host, values| {
            let [stream] = values else {
                return Err(host_error("expected resolver stream"));
            };
            host.resource::<Addresses>(stream)?;
            host.new_owned_result(Arc::new(Pollable(PollSource::Deterministic(true))))
                .map(Some)
        },
    );
}

pub(super) fn add_to_linker(linker: &mut ComponentLinker, context: &Wasi02Ctx, version: &str) {
    add_network(linker, context, version);
    add_tcp(linker, context, version, Version::V2);
    add_udp(linker, version);
    let tcp = format!("wasi:sockets/tcp@{version}");
    let network = Arc::clone(&context.network);
    linker.define_instance_resource_func(
        &tcp,
        "[method]tcp-socket.start-connect",
        move |_, host, values| {
            let [socket, handle, address] = values else {
                return Err(host_error("expected socket, network and address"));
            };
            if !Arc::ptr_eq(&network, &host.resource::<Network>(handle)?) {
                return Ok(Some(Version::V2.error("access-denied")));
            }
            let Some(address) = address::decode(address) else {
                return Ok(Some(Version::V2.error("invalid-argument")));
            };
            let socket = host.resource::<Mutex<Tcp>>(socket)?;
            let result = lock_result(&socket)?.start(&network, address);
            Ok(Some(result.map_or_else(
                |code| Version::V2.error(code),
                |()| ok(None),
            )))
        },
    );
    linker.define_instance_resource_func(
        &tcp,
        "[method]tcp-socket.subscribe",
        |_, host, values| {
            let [socket] = values else {
                return Err(host_error("expected TCP socket"));
            };
            let socket = host.resource::<Mutex<Tcp>>(socket)?;
            host.new_owned_result(Arc::new(Pollable(PollSource::Tcp(socket))))
                .map(Some)
        },
    );
    linker.define_instance_resource_func(
        &tcp,
        "[method]tcp-socket.finish-connect",
        |_, host, values| {
            let [socket] = values else {
                return Err(host_error("expected TCP socket"));
            };
            let socket = host.resource::<Mutex<Tcp>>(socket)?;
            let connection = match lock_result(&socket)?.finish(false) {
                Ok(connection) => connection,
                Err(code) => return Ok(Some(Version::V2.error(code))),
            };
            let input = Arc::new(Mutex::new(InputStream {
                bytes: Vec::new(),
                cursor: 0,
                tcp: Some(Arc::clone(&connection)),
            }));
            let output = Arc::new(Mutex::new(OutputStream {
                bytes: Vec::new(),
                permit: 0,
                target: Some(OutputTarget::Tcp(connection)),
                tee: None,
            }));
            Ok(Some(ok(Some(Value::Tuple(vec![
                host.new_owned_result_tuple_element(0, input)?,
                host.new_owned_result_tuple_element(1, output)?,
            ])))))
        },
    );
    linker.define_instance_resource_func(&tcp, "[method]tcp-socket.shutdown", |_, host, values| {
        let [socket, Value::Enum(how)] = values else {
            return Err(host_error("expected TCP socket and shutdown direction"));
        };
        let direction = match how.as_str() {
            "receive" => Shutdown::Read,
            "send" => Shutdown::Write,
            "both" => Shutdown::Both,
            _ => return Ok(Some(Version::V2.error("invalid-argument"))),
        };
        let socket = host.resource::<Mutex<Tcp>>(socket)?;
        let socket = lock_result(&socket)?;
        let Some(connection) = socket.connection() else {
            return Ok(Some(Version::V2.error("invalid-state")));
        };
        Ok(Some(connection.stream.shutdown(direction).map_or_else(
            |e| Version::V2.error(error_code(&e)),
            |()| ok(None),
        )))
    });
}

fn add_udp(linker: &mut ComponentLinker, version: &str) {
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

pub(super) fn add_wasi_03(linker: &mut ComponentLinker, context: &Wasi02Ctx, version: &str) {
    add_tcp(linker, context, version, Version::V3);
    preview3::register(linker, context, version);
    let types = format!("wasi:sockets/types@{version}");
    linker.define_instance_func(&types, "[static]udp-socket.create", |_, _| {
        Ok(Some(Version::V3.error("access-denied")))
    });
    for method in [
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
    ] {
        define_denied(linker, &types, &format!("[method]udp-socket.{method}"));
    }
}

#[cfg(test)]
fn access_denied() -> Value {
    Version::V3.error("access-denied")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener};
    use std::time::Duration;

    fn borrowed(value: &Value) -> Value {
        let Value::Own(handle) = value else {
            panic!("expected owned handle, got {value:?}")
        };
        Value::Borrow(*handle)
    }

    fn payload(value: Value) -> Value {
        let Value::Result {
            ok: true,
            payload: Some(inner),
        } = value
        else {
            panic!("expected successful value, got {value:?}")
        };
        *inner
    }

    #[test]
    fn grants_reject_invalid_authorities_and_round_trip_ip_families() {
        for bad in [
            "",
            "*:27017",
            "localhost:0",
            "localhost",
            "localhost:99999",
            "::1:27017",
            "https://example.org:443",
            "user@host:80",
            "0.0.0.0:8080",
        ] {
            assert!(
                Wasi02Ctx::builder().allow_tcp_to(bad).build().is_err(),
                "{bad}"
            );
        }
        for name in ["127.0.0.1:27017", "[::1]:27017"] {
            let addr = name.parse::<SocketAddr>().unwrap();
            assert_eq!(address::decode(&address::encode(addr)), Some(addr));
            let context = Wasi02Ctx::builder().allow_tcp_to(name).build().unwrap();
            assert_eq!(
                context.network.lookup(&addr.ip().to_string()),
                Some([addr.ip()].as_slice())
            );
            assert_eq!(context.network.lookup("example.invalid"), None);
        }
    }

    #[test]
    fn preview2_guest_cannot_create_tcp_or_resolve_without_a_grant() {
        let engine = wasmd::Engine::default();
        let component = engine
            .compile_component(wasmd_text::encode(include_str!("sockets/client.wat")).unwrap())
            .unwrap();
        let context = Arc::new(Wasi02Ctx::builder().build().unwrap());
        let mut linker = ComponentLinker::new();
        crate::add_to_linker(&mut linker, &context);
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let network = borrowed(
            &instance
                .invoke(&mut store, "network", &[])
                .unwrap()
                .unwrap(),
        );
        let denied = Some(Version::V2.error("access-denied"));
        assert_eq!(
            instance
                .invoke(&mut store, "create", &[Value::Enum("ipv4".into())])
                .unwrap(),
            denied
        );
        assert_eq!(
            instance
                .invoke(
                    &mut store,
                    "resolve",
                    &[network, Value::String("localhost".into())]
                )
                .unwrap(),
            denied
        );
    }

    #[test]
    fn preview2_guest_resolves_connects_polls_and_exchanges_bytes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let engine = wasmd::Engine::default();
        let component = engine
            .compile_component(wasmd_text::encode(include_str!("sockets/client.wat")).unwrap())
            .unwrap();
        let context = Arc::new(
            Wasi02Ctx::builder()
                .allow_tcp_to(format!("localhost:{}", address.port()))
                .capture_stdout()
                .tee_output(|_| panic!("TCP writes must stay out of captured stdio"))
                .build()
                .unwrap(),
        );
        let mut linker = ComponentLinker::new();
        crate::add_to_linker(&mut linker, &context);
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let mut call = |name: &str, args: &[Value]| {
            instance
                .invoke(&mut store, name, args)
                .unwrap_or_else(|error| panic!("{name}: {error}"))
        };
        let network = borrowed(&call("network", &[]).unwrap());
        assert_eq!(
            call(
                "resolve",
                &[network.clone(), Value::String("denied.invalid".into())]
            ),
            Some(Version::V2.error("access-denied"))
        );
        let dns = borrowed(&payload(
            call(
                "resolve",
                &[network.clone(), Value::String("LOCALHOST".into())],
            )
            .unwrap(),
        ));
        let mut ips = Vec::new();
        while let Value::Option(Some(ip)) =
            payload(call("next", std::slice::from_ref(&dns)).unwrap())
        {
            ips.push(*ip);
        }
        assert!(ips.contains(&address::ip(address.ip())));
        let socket = borrowed(&payload(
            call("create", &[Value::Enum("ipv4".into())]).unwrap(),
        ));
        let wrong_port = SocketAddr::new(address.ip(), 1);
        assert_eq!(
            call(
                "start",
                &[socket.clone(), network.clone(), address::encode(wrong_port)]
            ),
            Some(Version::V2.error("access-denied"))
        );
        assert_eq!(
            call(
                "start",
                &[socket.clone(), network, address::encode(address)]
            ),
            Some(ok(None))
        );
        let pollable = borrowed(&call("subscribe", std::slice::from_ref(&socket)).unwrap());
        assert_eq!(call("block", &[pollable]), None);
        let Value::Tuple(streams) = payload(call("finish", &[socket]).unwrap()) else {
            panic!("expected stream pair")
        };
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        assert_eq!(
            call(
                "write",
                &[borrowed(&streams[1]), Value::List(vec![Value::U8(17)])]
            ),
            Some(ok(None))
        );
        let mut byte = [0];
        peer.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [17]);
        peer.write_all(&[42]).unwrap();
        drop(peer);
        assert_eq!(
            call("read", &[borrowed(&streams[0]), Value::U64(16)]),
            Some(ok(Some(Value::List(vec![Value::U8(42)]))))
        );
        assert_eq!(
            call("read", &[borrowed(&streams[0]), Value::U64(16)]),
            Some(crate::closed())
        );
    }

    #[test]
    fn preview3_guest_sends_while_receive_is_pending() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let engine = wasmd::Engine::default();
        let source = include_str!("sockets/client-03.wat").replace(
            ";;ERROR-CODE;;",
            &crate::contract_031::error_declarations("sockets", "0.3.3"),
        );
        let component = engine
            .compile_component(wasmd_text::encode(&source).unwrap())
            .unwrap();
        let context = Arc::new(
            Wasi02Ctx::builder()
                .allow_tcp_to(address.to_string())
                .build()
                .unwrap(),
        );
        let mut linker = ComponentLinker::new();
        crate::add_wasi_03_to_linker(&mut linker, &context);
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        // A fast loopback reply can mask an invalid synchronous wait.
        assert!(instance.get_func("run").unwrap().function_type().async_);
        let socket = payload(
            instance
                .invoke(&mut store, "create", &[Value::Enum("ipv4".into())])
                .unwrap()
                .unwrap(),
        );
        assert_eq!(
            instance
                .invoke(
                    &mut store,
                    "connect",
                    &[borrowed(&socket), address::encode(address)]
                )
                .unwrap(),
            Some(ok(None))
        );
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let worker = std::thread::spawn(move || {
            let mut request = Vec::new();
            peer.read_to_end(&mut request).unwrap();
            assert_eq!(request, [17]);
            peer.write_all(&[42]).unwrap();
        });
        assert_eq!(
            instance.invoke(&mut store, "run", &[socket]).unwrap(),
            Some(Value::U32(42))
        );
        worker.join().unwrap();
        assert_eq!(instance.streams().live_handle_count().unwrap(), 0);
        assert_eq!(instance.futures().live_handle_count().unwrap(), 0);
    }

    #[test]
    fn wasi_03_dns_and_socket_grants_are_scoped_to_allowed_hosts() {
        use wasmd::{CanonicalValue, Engine};
        let engine = Engine::default();
        let context = std::sync::Arc::new(super::super::Wasi02Ctx::builder().build().unwrap());
        let mut linker = ComponentLinker::new();
        super::super::add_wasi_03_to_linker(&mut linker, &context);
        let allowed = Arc::new(
            Wasi02Ctx::builder()
                .allow_tcp_to("127.0.0.1:27017")
                .build()
                .unwrap(),
        );
        let mut granted = ComponentLinker::new();
        crate::add_wasi_03_to_linker(&mut granted, &allowed);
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
            let client = engine
                .instantiate_component(&component, &granted, &mut store)
                .unwrap();
            assert_eq!(
                client
                    .invoke(&mut store, "dns", &[Value::String("127.0.0.1".into())])
                    .unwrap(),
                Some(ok(Some(Value::List(vec![address::ip(
                    [127, 0, 0, 1].into()
                )]))))
            );
            assert_eq!(
                client
                    .invoke(&mut store, "udp", &[Value::Enum("ipv4".into())])
                    .unwrap(),
                Some(access_denied())
            );
        }
    }
}
