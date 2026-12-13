use super::{authority, reactor};
use crate::{WasiCtx, WasiLimits, WasiSocketPerms, add_to_linker, add_to_linker_async};
use std::{
    io::{ErrorKind, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::{Arc, mpsc},
    task::{Context, Poll, Wake, Waker},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};
use wasmd_binary::decode_module;
use wasmd_runtime::{AsyncExecutor, Instance, Linker, Store, Trap, Value};
use wasmd_validation::ValidatedModule;

const GUEST: &str = r#"(module
  (import "wasmd_net_v1" "tcp_connect" (func $tcp (param i32 i32 i32 i32 i32) (result i32)))
  (import "wasmd_net_v1" "tls_connect" (func $tls (param i32 i32 i32 i32 i32) (result i32)))
  (import "wasmd_net_v1" "dns_resolve" (func $dns (param i32 i32 i32 i32 i32 i32) (result i32)))
  (import "wasmd_net_v1" "mongodb_srv" (func $srv (param i32 i32 i32 i32 i32) (result i32)))
  (import "wasmd_net_v1" "dns_txt" (func $txt (param i32 i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_close" (func $close (param i32) (result i32)))
  (import "wasi_snapshot_preview1" "poll_oneoff" (func $poll (param i32 i32 i32 i32) (result i32)))
  (memory 1)
  (data (i32.const 128) "127.0.0.1")
  (data (i32.const 144) "localhost")
  (data (i32.const 160) "ping")
  (func (export "records") (result i32 i32)
    i32.const 144 i32.const 9 i32.const 256 i32.const 64 i32.const 32 call $srv
    i32.const 144 i32.const 9 i32.const 256 i32.const 64 i32.const 32 call $txt)
  (func (export "tcp") (param $port i32) (result i32)
    i32.const 128 i32.const 9 local.get $port i32.const 2000 i32.const 0 call $tcp)
  (func (export "tls") (param $port i32) (result i32)
    i32.const 128 i32.const 9 local.get $port i32.const 2000 i32.const 0 call $tls)
  (func (export "invalid_out") (param $port i32) (result i32)
    i32.const 128 i32.const 9 local.get $port i32.const 2000 i32.const 65535 call $tcp)
  (func (export "dns") (param $port i32) (result i32 i32 i32)
    i32.const 128 i32.const 9 local.get $port i32.const 256 i32.const 64 i32.const 32 call $dns
    i32.const 32 i32.load i32.const 256 i32.load)
  (func (export "tiny") (param $port i32) (result i32 i32)
    i32.const 128 i32.const 9 local.get $port i32.const 256 i32.const 0 i32.const 32 call $dns
    i32.const 32 i32.load)
  (func (export "lookup") (param $port i32) (result i32 i32)
    i32.const 144 i32.const 9 local.get $port i32.const 256 i32.const 512 i32.const 32 call $dns
    i32.const 32 i32.load i32.const 0 i32.gt_u)
  (func (export "wait") (param $fd i32) (result i32)
    i32.const 520 i32.const 1 i32.store8
    i32.const 528 local.get $fd i32.store
    i32.const 512 i32.const 768 i32.const 1 i32.const 28 call $poll)
  (func (export "read_one") (param $fd i32) (result i32 i32 i32)
    i32.const 8 i32.const 160 i32.store
    i32.const 12 i32.const 1 i32.store
    local.get $fd i32.const 8 i32.const 1 i32.const 16 call $read
    i32.const 16 i32.load i32.const 160 i32.load8_u)
  (func (export "roundtrip") (param $port i32) (result i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)
    (local $fd i32)
    i32.const 128 i32.const 9 local.get $port i32.const 2000 i32.const 0 call $tcp
    i32.const 0 i32.load local.set $fd
    i32.const 8 i32.const 160 i32.store
    i32.const 12 i32.const 4 i32.store
    local.get $fd i32.const 8 i32.const 1 i32.const 16 call $read
    local.get $fd i32.const 8 i32.const 1 i32.const 20 call $write
    i32.const 20 i32.load
    i32.const 520 i32.const 1 i32.store8
    i32.const 528 local.get $fd i32.store
    i32.const 576 i32.const 1 i32.store
    i32.const 584 i64.const 3000000000 i64.store
    i32.const 512 i32.const 768 i32.const 2 i32.const 28 call $poll
    i32.const 776 i32.load16_u i32.const 778 i32.load8_u
    local.get $fd i32.const 8 i32.const 1 i32.const 24 call $read
    i32.const 160 i32.load8_u
    local.get $fd call $close))"#;

fn guest(ctx: &Arc<WasiCtx>, asynchronous: bool) -> (Instance, Store) {
    let parsed = decode_module(&wasmd_text::encode(GUEST).unwrap()).unwrap();
    let module = ValidatedModule::new(parsed).unwrap();
    let mut linker = Linker::new();
    if asynchronous {
        add_to_linker_async(&mut linker, ctx);
    } else {
        add_to_linker(&mut linker, ctx);
    }
    let mut store = Store::default();
    let instance = Instance::instantiate(module, &linker, &mut store).unwrap();
    (instance, store)
}

#[test]
fn endpoint_grants_are_exact_and_validate_syntax() {
    for invalid in [
        "*:80",
        "db",
        "db:0",
        "db:65536",
        "a..b:80",
        "db/path:1",
        "::1:80",
        "[db]:80",
    ] {
        assert!(
            WasiCtx::builder().allow_tcp(invalid).build().is_err(),
            "{invalid}"
        );
    }
    assert_eq!(authority("[::1]:443").unwrap(), ("::1".into(), 443));
    assert_eq!(authority("DB.Local:80").unwrap(), ("db.local".into(), 80));
}

#[test]
fn dns_query_and_connection_grants_are_independent() {
    let ctx = Arc::new(
        WasiCtx::builder()
            .allow_tcp("localhost:27017")
            .build()
            .unwrap(),
    );
    let (instance, mut store) = guest(&ctx, false);
    assert_eq!(
        instance.invoke(&mut store, "records", &[]).unwrap(),
        [Value::I32(76), Value::I32(76)]
    );
    let ctx = Arc::new(WasiCtx::builder().allow_dns("localhost").build().unwrap());
    let (instance, mut store) = guest(&ctx, false);
    assert_eq!(
        instance
            .invoke(&mut store, "lookup", &[Value::I32(1)])
            .unwrap()[0],
        Value::I32(0)
    );
    assert!(
        WasiCtx::builder()
            .allow_dns("*.example.org")
            .build()
            .is_err()
    );
    assert!(
        !ctx.network
            .permits("tls_connect", &authority("localhost:27017").unwrap())
    );
}

#[test]
fn outbound_permissions_and_dns_buffer_contract() {
    let empty = Arc::new(WasiCtx::builder().build().unwrap());
    let (instance, mut store) = guest(&empty, false);
    for operation in ["dns", "tcp", "tls"] {
        let result = instance
            .invoke(&mut store, operation, &[Value::I32(9)])
            .unwrap();
        assert_eq!(result[0], Value::I32(76));
    }
    let ctx = Arc::new(
        WasiCtx::builder()
            .allow_tcp("127.0.0.1:9")
            .allow_tcp("LOCALHOST:9")
            .build()
            .unwrap(),
    );
    let (instance, mut store) = guest(&ctx, false);
    let mut invoke = |name, port| {
        instance
            .invoke(&mut store, name, &[Value::I32(port)])
            .unwrap()
    };
    assert_eq!(invoke("tls", 9), [Value::I32(76)]);
    assert_eq!(invoke("tcp", 10), [Value::I32(76)]);
    assert_eq!(invoke("invalid_out", 9), [Value::I32(21)]);
    assert_eq!(invoke("tiny", 9), [Value::I32(42), Value::I32(9)]);
    assert_eq!(
        invoke("dns", 9),
        [
            Value::I32(0),
            Value::I32(9),
            Value::I32(u32::from_le_bytes(*b"127."))
        ]
    );
    assert_eq!(invoke("lookup", 9), [Value::I32(0), Value::I32(1)]);
}

#[test]
fn async_tcp_uses_nonblocking_io_and_mixed_clock_readiness() {
    exercise_tcp(false);
}

#[test]
fn cancelling_a_socket_wait_drops_the_host_future() {
    exercise_tcp(true);
}

fn exercise_tcp(cancel: bool) {
    reactor().unwrap().block_on(async {
        timeout(Duration::from_secs(6), exchange(cancel))
            .await
            .unwrap();
    });
}

async fn exchange(cancel: bool) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let ctx = Arc::new(
        WasiCtx::builder()
            .allow_tcp(address.to_string())
            .build()
            .unwrap(),
    );
    let (instance, store) = guest(&ctx, true);
    let call = AsyncExecutor::default().invoke(
        store,
        instance,
        "roundtrip",
        vec![Value::I32(u32::from(address.port()))],
    );
    let (mut peer, _) = listener.accept().await.unwrap();
    let mut input = [0; 4];
    peer.read_exact(&mut input).await.unwrap();
    assert_eq!(&input, b"ping");
    if cancel {
        call.cancel();
        assert_eq!(call.await.result(), &Err(Trap::Cancelled));
        assert!(
            ctx.audit_events()
                .iter()
                .all(|event| event.operation != "poll_oneoff")
        );
        return;
    }
    peer.write_all(b"!").await.unwrap();
    let values = [0, 6, 0, 4, 0, 0, 1, 0, u32::from(b'!'), 0].map(Value::I32);
    assert_eq!(call.await.result(), &Ok(values.to_vec()));
    assert_eq!(ctx.state.lock().unwrap().descriptors.len(), 3);
}

#[test]
fn preopened_listener_poll_has_a_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let limits = WasiLimits {
        max_poll_duration: Duration::from_millis(10),
        ..WasiLimits::default()
    };
    let ctx = Arc::new(
        WasiCtx::builder()
            .limits(limits)
            .preopened_tcp_listener(7, listener)
            .build()
            .unwrap(),
    );
    let (instance, mut store) = guest(&ctx, false);
    assert_eq!(
        instance.invoke(&mut store, "wait", &[Value::I32(7)]),
        Ok(vec![Value::I32(73)])
    );
}

struct Notify(mpsc::SyncSender<()>);
impl Wake for Notify {
    fn wake(self: Arc<Self>) {
        let _ = self.0.try_send(());
    }
}

#[test]
fn nonblocking_guest_read_registers_a_waker_that_outlives_the_host_call() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let ctx = Arc::new(
        WasiCtx::builder()
            .preopened_tcp_stream(7, listener.accept().unwrap().0)
            .build()
            .unwrap(),
    );
    ctx.state
        .lock()
        .unwrap()
        .descriptors
        .get_mut(&7)
        .unwrap()
        .fd_flags = super::FDFLAG_NONBLOCK;
    let (instance, mut store) = guest(&ctx, false);
    let (tx, rx) = mpsc::sync_channel(1);
    ctx.set_nonblocking_waker(Some(Waker::from(Arc::new(Notify(tx)))));
    let read = |store: &mut Store| {
        instance
            .invoke(store, "read_one", &[Value::I32(7)])
            .unwrap()
    };
    assert_eq!(
        read(&mut store)[0],
        Value::I32(u32::from(super::ERRNO_AGAIN))
    );
    ctx.set_nonblocking_waker(None);
    peer.write_all(b"x").unwrap();
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(read(&mut store), [0, 1, u32::from(b'x')].map(Value::I32));
}

#[test]
fn stream_readiness_wakes_without_consuming_input() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let ctx = Arc::new(
        WasiCtx::builder()
            .preopened_tcp_stream(7, listener.accept().unwrap().0)
            .build()
            .unwrap(),
    );
    let (tx, rx) = mpsc::sync_channel(1);
    let waker = Waker::from(Arc::new(Notify(tx)));
    let mut cx = Context::from_waker(&waker);
    let (instance, mut store) = guest(&ctx, false);
    let wait = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let ready = |write, cx: &mut Context<'_>| loop {
        match ctx.poll_socket_ready(7, write, cx) {
            Poll::Pending => wait(),
            Poll::Ready(result) => break result.unwrap(),
        }
    };
    assert!(ctx.poll_socket_ready(7, false, &mut cx).is_pending());
    peer.write_all(b"x").unwrap();
    wait();
    for expected in [1, 0] {
        if expected == 0 {
            peer.shutdown(Shutdown::Write).unwrap();
        }
        ready(false, &mut cx);
        assert!(matches!(
            ctx.poll_socket_ready(7, false, &mut cx),
            Poll::Ready(Ok(()))
        ));
        assert_eq!(
            instance.invoke(&mut store, "read_one", &[Value::I32(7)]),
            Ok([0, expected, u32::from(b'x')].map(Value::I32).to_vec())
        );
    }
    ready(true, &mut cx);
}

#[test]
fn stream_readiness_checks_descriptor_and_rights() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let _peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let ctx = WasiCtx::builder()
        .preopened_tcp_stream_with_permissions(
            7,
            listener.accept().unwrap().0,
            WasiSocketPerms::SEND,
        )
        .preopened_tcp_listener(8, listener)
        .build()
        .unwrap();
    let mut cx = Context::from_waker(Waker::noop());
    for (fd, error) in [
        (0, ErrorKind::InvalidInput),
        (7, ErrorKind::PermissionDenied),
        (8, ErrorKind::InvalidInput),
        (9, ErrorKind::NotFound),
    ] {
        assert!(
            matches!(ctx.poll_socket_ready(fd, false, &mut cx), Poll::Ready(Err(e)) if e.kind() == error)
        );
    }
    ctx.state
        .lock()
        .unwrap()
        .descriptors
        .get_mut(&7)
        .unwrap()
        .rights_base &= !super::RIGHT_POLL_FD_READWRITE;
    assert!(
        matches!(ctx.poll_socket_ready(7, true, &mut cx), Poll::Ready(Err(e)) if e.kind() == ErrorKind::PermissionDenied)
    );
}
