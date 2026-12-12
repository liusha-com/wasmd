//! Capability-oriented WASI 0.3 host interfaces for Wasmd components.
//!
//! The capability context is shared with the stable WASI 0.2 implementation so an embedder can
//! grant one coherent set of arguments, environment, clocks, randomness and preopened paths while
//! linking components from either generation. Interface names and semantics remain versioned.

#![forbid(unsafe_code)]

use std::sync::Arc;

use wasmd::{Component as WasmdComponent, ComponentExternalKind, ComponentLinker};

pub use wasmd_wasi_02::{
    HttpFilterAction, HttpFilterRequest, HttpFilterRequestOptions, IncomingHttpRequest,
    OutgoingHttpResponse, WASI_03_SUPPORTED_VERSIONS, Wasi02Ctx as Wasi03Ctx,
    Wasi02CtxBuilder as Wasi03CtxBuilder, Wasi02Error as Wasi03Error,
    add_wasi_03_http_filter_to_linker as add_http_filter_to_linker, handle_filter_request_03,
    handle_filter_response_03, handle_incoming_03,
};

/// Legacy preferred version retained for API compatibility; see [`WASI_03_SUPPORTED_VERSIONS`].
pub const WASI_03_VERSION: &str = "0.3.0";
/// Official source revision for the additional 0.3.1 contracts.
pub const WASI_031_REVISION: &str = "59e48bfe3fae9bf2480eb15abd8f55999eb3b395";
/// Official WebAssembly/WASI v0.3.2 source revision.
pub const WASI_032_REVISION: &str = "bdadbbb8cadd287cc5014c4b5a0bf76efc60291c";
/// Official WebAssembly/WASI v0.3.3 source revision.
pub const WASI_033_REVISION: &str = "b21c0a17b777e13af68e2a34dd4e3b4ec4523b3e";
/// Official WebAssembly/WASI commit defining [`WASI_03_VERSION`].
pub const WASI_03_REVISION: &str = "3ee2a590c766594ae44a54730fc74fc27da5c609";
/// Fully-qualified WIT world implemented by WASI 0.3 command components.
pub const WASI_03_COMMAND_WORLD: &str = "wasi:cli/command@0.3.0";
/// Interface families in the ratified WASI 0.3 CLI and HTTP service worlds.
pub const WASI_03_INTERFACE_FAMILIES: &[&str] = &[
    "wasi:cli/environment",
    "wasi:cli/exit",
    "wasi:cli/stdin",
    "wasi:cli/stdout",
    "wasi:cli/stderr",
    "wasi:cli/terminal-input",
    "wasi:cli/terminal-output",
    "wasi:cli/terminal-stdin",
    "wasi:cli/terminal-stdout",
    "wasi:cli/terminal-stderr",
    "wasi:clocks/monotonic-clock",
    "wasi:clocks/system-clock",
    "wasi:filesystem/types",
    "wasi:filesystem/preopens",
    "wasi:random/random",
    "wasi:random/insecure",
    "wasi:random/insecure-seed",
    "wasi:http/types",
    "wasi:http/client",
    "wasi:http/handler",
    "wasi:sockets/types",
    "wasi:sockets/ip-name-lookup",
];

/// Operational interfaces, including the bounded stdio streams added in M17.8.
/// Stdin/file reads are finite snapshots; this is not a claim of live OS I/O.
pub const WASI_03_OPERATIONAL_FAMILIES: &[&str] = &[
    "wasi:cli/environment",
    "wasi:cli/exit",
    "wasi:cli/stdin",
    "wasi:cli/stdout",
    "wasi:cli/stderr",
    "wasi:clocks/monotonic-clock",
    "wasi:clocks/system-clock",
    "wasi:filesystem/types",
    "wasi:filesystem/preopens",
    "wasi:random/random",
    "wasi:random/insecure",
    "wasi:random/insecure-seed",
    "wasi:http/types",
    "wasi:http/client",
    "wasi:http/handler",
];

/// Interfaces intentionally denied by the built-in WASI host capability profile.
/// Their constructors/DNS entry point return typed access-denied errors; embedders cannot
/// accidentally acquire ambient network access.
pub const WASI_03_ASYNC_TRANSFER_FAMILIES: &[&str] =
    &["wasi:sockets/types", "wasi:sockets/ip-name-lookup"];

/// Adds the ratified WASI 0.3 imported instances to a component linker.
pub fn add_to_linker(linker: &mut ComponentLinker, context: &Arc<Wasi03Ctx>) {
    wasmd_wasi_02::add_wasi_03_to_linker(linker, context);
}

/// Finds a unique command instance at an explicitly supported stable version.
/// Returns `None` for unsupported versions or multiple matching exports.
#[must_use]
pub fn command_export_name(component: &WasmdComponent) -> Option<&str> {
    export_name(component, "wasi:cli/run")
}

/// Finds a unique HTTP handler instance at an explicitly supported stable version.
#[must_use]
pub fn handler_export_name(component: &WasmdComponent) -> Option<&str> {
    export_name(component, "wasi:http/handler")
}

fn export_name<'a>(component: &'a WasmdComponent, family: &str) -> Option<&'a str> {
    let mut matches = component
        .exports()
        .iter()
        .filter(|export| {
            export.kind == ComponentExternalKind::Instance
                && export
                    .name
                    .name
                    .split_once('@')
                    .is_some_and(|(name, version)| {
                        name == family && WASI_03_SUPPORTED_VERSIONS.contains(&version)
                    })
                && export.name.version_suffix.is_none()
        })
        .map(|export| export.name.name.as_str());
    let name = matches.next()?;
    matches.next().is_none().then_some(name)
}
