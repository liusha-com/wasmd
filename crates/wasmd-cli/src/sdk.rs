//! Wasmd's versioned, memory-aware component imports. The Rust component's
//! WASI adapter owns its files. SDK sockets live in a separate context and
//! never enter that adapter's descriptor table.
use crate::{CliError, launch::NetworkOptions};
use std::sync::Arc;
use wasmd::{Component, ComponentExternalKind, ComponentLinker, Linker, WasiCtx};

pub(crate) const HANDLE: &str = "wasmd-http-handle";
pub(crate) const POLL: &str = "wasmd-http-poll";
const NET: &str = "wasmd:guest/net-v1@1.0.0";

pub(crate) fn uses_network(component: &Component) -> bool {
    component.imports().iter().any(|i| i.name.name == NET)
}

pub(crate) fn imports_wasi_03(component: &Component) -> bool {
    component.imports().iter().any(|import| {
        import
            .name
            .name
            .split_once('@')
            .is_some_and(|(name, version)| {
                name.starts_with("wasi:")
                    && wasmd_wasi_03::WASI_03_SUPPORTED_VERSIONS.contains(&version)
            })
    })
}

pub(crate) fn handler(component: &Component) -> Option<&'static str> {
    [POLL, HANDLE].into_iter().find(|name| {
        component
            .exports()
            .iter()
            .any(|export| export.kind == ComponentExternalKind::Func && export.name.name == *name)
    })
}

pub(crate) fn network_context(network: &NetworkOptions) -> Result<Arc<WasiCtx>, CliError> {
    network
        .core(WasiCtx::builder())
        .build()
        .map(Arc::new)
        .map_err(|e| CliError::input(e.to_string()))
}

pub(crate) fn add_network_to_linker(
    linker: &mut ComponentLinker,
    network: &NetworkOptions,
) -> Result<(), CliError> {
    let mut core = Linker::new();
    wasmd::add_wasi_to_linker_async(&mut core, &network_context(network)?);
    link_network(linker, &core);
    Ok(())
}

fn bind(
    linker: &mut ComponentLinker,
    core: &Linker,
    interface: &str,
    namespace: &str,
    functions: &[&str],
) {
    for name in functions {
        let function = core
            .get_func(namespace, name)
            .expect("registered Wasmd host function");
        linker.define_lowered_instance_func(interface, &name.replace('_', "-"), function);
    }
}

pub(crate) fn link_network(linker: &mut ComponentLinker, core: &Linker) {
    bind(
        linker,
        core,
        NET,
        wasmd::NETWORK_MODULE,
        &[
            "tcp_connect",
            "tls_connect",
            "dns_resolve",
            "dns_txt",
            "mongodb_srv",
        ],
    );
    bind(
        linker,
        core,
        NET,
        "wasi_snapshot_preview1",
        &["fd_read", "fd_write", "fd_close", "poll_oneoff"],
    );
}

pub(crate) fn link_http(linker: &mut ComponentLinker, core: &Linker) {
    bind(
        linker,
        core,
        "wasmd:guest/http-v1@1.0.0",
        "wasmd_http_v1",
        &["request_head", "request_body", "respond"],
    );
    bind(
        linker,
        core,
        "wasmd:guest/http-v2@1.0.0",
        "wasmd_http_v2",
        &["wait_io"],
    );
}
