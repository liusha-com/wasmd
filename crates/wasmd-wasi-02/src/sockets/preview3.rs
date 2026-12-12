//! WASI 0.3 stream/future adapters over the granted TCP transport.
use std::io::{self, Read};
use std::net::Shutdown;
use std::sync::{Arc, Mutex};

use super::{Connection, Tcp, Version, address, error_code};
use crate::{Wasi02Ctx, host_error, lock_result, ok};
use wasmd::{CanonicalValue as Value, ComponentLinker};

struct Half(Arc<Connection>, Shutdown);
impl Drop for Half {
    fn drop(&mut self) {
        let _ = self.0.stream.shutdown(self.1);
    }
}

impl Read for Half {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.0.stream).read(buf)
    }
}

impl Half {
    fn send(&self, values: &[Option<Value>]) -> Result<(), Value> {
        let mut bytes = values
            .iter()
            .map(|v| match v {
                Some(Value::U8(byte)) => Ok(*byte),
                _ => Err(Version::V3.error("invalid-argument")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.0
            .flush(&mut bytes, true)
            .map_err(|e| Version::V3.error(error_code(&e)))?;
        Ok(())
    }
}

pub(super) fn register(linker: &mut ComponentLinker, context: &Wasi02Ctx, version: &str) {
    let network = Arc::clone(&context.network);
    linker.define_instance_func(
        format!("wasi:sockets/ip-name-lookup@{version}"),
        "resolve-addresses",
        move |_, values| {
            let [Value::String(name)] = values else {
                return Err(host_error("expected hostname"));
            };
            let Some(addresses) = network.lookup(name) else {
                return Ok(Some(Version::V3.error("access-denied")));
            };
            Ok(Some(ok(Some(Value::List(
                addresses.iter().copied().map(address::ip).collect(),
            )))))
        },
    );

    let types = format!("wasi:sockets/types@{version}");
    let network = Arc::clone(&context.network);
    linker.define_instance_resource_func(
        &types,
        "[method]tcp-socket.connect",
        move |_, host, values| {
            let [socket, address] = values else {
                return Err(host_error("expected TCP socket and remote address"));
            };
            let Some(address) = address::decode(address) else {
                return Ok(Some(Version::V3.error("invalid-argument")));
            };
            let socket = host.resource::<Mutex<Tcp>>(socket)?;
            let mut socket = lock_result(&socket)?;
            let result = socket
                .start(&network, address)
                .and_then(|()| socket.finish(true));
            Ok(Some(
                result.map_or_else(|code| Version::V3.error(code), |_| ok(None)),
            ))
        },
    );
    add_streams(
        linker,
        &types,
        usize::try_from(context.max_stream_bytes).unwrap_or(usize::MAX),
    );
}

fn add_streams(linker: &mut ComponentLinker, types: &str, limit: usize) {
    linker.define_instance_resource_func(
        types,
        "[method]tcp-socket.send",
        move |store, host, values| {
            let [socket, stream] = values else {
                return Err(host_error("expected TCP socket and byte stream"));
            };
            let socket = host.resource::<Mutex<Tcp>>(socket)?;
            let sender = {
                let mut socket = lock_result(&socket)?;
                if socket.send_started || socket.connection().is_none() {
                    None
                } else {
                    socket.send_started = true;
                    socket
                        .connection()
                        .cloned()
                        .map(|connection| Half(connection, Shutdown::Write))
                }
            };
            host.consume_stream_to_future(
                store,
                stream,
                limit,
                ok(None),
                Version::V3.error("out-of-memory"),
                move |values| {
                    sender
                        .as_ref()
                        .ok_or_else(|| Version::V3.error("invalid-state"))?
                        .send(values)
                },
            )
            .map(Some)
        },
    );
    linker.define_instance_resource_func(
        types,
        "[method]tcp-socket.receive",
        move |_, host, values| {
            let [socket] = values else {
                return Err(host_error("expected TCP socket"));
            };
            let socket = host.resource::<Mutex<Tcp>>(socket)?;
            let mut socket = lock_result(&socket)?;
            let receiver = socket
                .connection()
                .cloned()
                .filter(|_| !socket.receive_started);
            let (stream, completion) = if let Some(connection) = receiver {
                socket.receive_started = true;
                host.new_polled_byte_stream(
                    Half(connection, Shutdown::Read),
                    limit,
                    ok(None),
                    Version::V3.error("connection-reset"),
                )?
            } else {
                (
                    host.new_ready_stream_result(Vec::new())?,
                    host.new_ready_future_result(Some(Version::V3.error("invalid-state")))?,
                )
            };
            Ok(Some(Value::Tuple(vec![stream, completion])))
        },
    );
}
