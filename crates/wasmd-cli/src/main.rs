//! Stable command-line interface for `Wasmd`.

#![forbid(unsafe_code)]

mod diagnostics;
mod launch;
mod metrics;
mod registry;
mod server;
mod upgrade;
mod volumes;

use serde::Serialize;
use serde_json::json;
use std::{
    ffi::OsString,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::Duration,
};
use wasmd::{
    CanonicalValue, ComponentExecutionErrorKind, ComponentLinker, Config, DecoderConfig, Engine,
    ErrorKind, Linker, RuntimeConfig, Trap, Value, WasiCtx, add_wasi_to_linker,
};
use wasmd_wasi_02::{Wasi02Ctx, add_to_linker as add_wasi_02_to_linker, command_export_name};
use wasmd_wasi_03::{
    add_to_linker as add_wasi_03_to_linker, command_export_name as wasi_03_command_export_name,
};

const EXIT_USAGE: i32 = 2;
const EXIT_INPUT: i32 = 3;
const EXIT_COMPILE: i32 = 4;
const EXIT_LINK: i32 = 5;
const EXIT_TRAP: i32 = 6;
const EXIT_SPEC: i32 = 7;
const EXIT_REGISTRY: i32 = 8;
const WORKER_THREAD_STACK_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn cli_decoder_config() -> DecoderConfig {
    DecoderConfig {
        max_nesting_depth: 4_096,
        ..DecoderConfig::default()
    }
}

fn main() {
    let arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
    let json_output = arguments.iter().any(|value| value == "--json");
    match execute_on_worker(arguments) {
        Ok(output) => {
            if json_output {
                println!("{output}");
            } else if let Err(error) = write_human_output(&output) {
                eprintln!("wasmd: cannot write output: {error}");
                std::process::exit(EXIT_INPUT);
            }
        }
        Err(error) => {
            if error.kind == "process_exit" {
                if let Some(stdout) = &error.stdout {
                    let _ = io::stdout().write_all(stdout.as_bytes());
                }
                if let Some(stderr) = &error.stderr {
                    let _ = io::stderr().write_all(stderr.as_bytes());
                }
                std::process::exit(error.exit_code);
            }
            if json_output {
                eprintln!(
                    "{}",
                    serde_json::to_string(&error).expect("CLI error serializes")
                );
            } else {
                eprintln!("wasmd: {}", error.message);
                if let Some(diagnostics) = &error.diagnostics {
                    let _ = diagnostics.write_human(&mut io::stderr().lock());
                }
            }
            std::process::exit(error.exit_code);
        }
    }
}

fn execute_on_worker(arguments: Vec<OsString>) -> Result<String, CliError> {
    std::thread::Builder::new()
        .name("wasmd-worker".to_owned())
        .stack_size(WORKER_THREAD_STACK_BYTES)
        .spawn(move || execute(arguments))
        .map_err(|error| CliError::input(format!("cannot start runtime worker: {error}")))?
        .join()
        .map_err(|_| {
            CliError::new(
                "WASMD_CLI_WORKER_PANIC",
                "runtime",
                "runtime worker thread panicked",
                EXIT_TRAP,
            )
        })?
}

#[derive(Debug, Serialize)]
struct CliError {
    code: &'static str,
    kind: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<Box<diagnostics::Report>>,
    #[serde(skip)]
    exit_code: i32,
    #[serde(skip)]
    stdout: Option<String>,
    #[serde(skip)]
    stderr: Option<String>,
}

impl CliError {
    fn new(
        code: &'static str,
        kind: &'static str,
        message: impl Into<String>,
        exit_code: i32,
    ) -> Self {
        Self {
            code,
            kind,
            message: message.into(),
            diagnostics: None,
            exit_code,
            stdout: None,
            stderr: None,
        }
    }
    fn usage(message: impl Into<String>) -> Self {
        Self::new("WASMD_CLI_USAGE", "usage", message, EXIT_USAGE)
    }
    fn input(message: impl Into<String>) -> Self {
        Self::new("WASMD_CLI_INPUT", "input", message, EXIT_INPUT)
    }

    fn process_exit(status: u32, stdout: Option<String>, stderr: Option<String>) -> Self {
        let exit_code = i32::try_from(status).unwrap_or(i32::from(u8::MAX));
        Self {
            code: "WASMD_CLI_PROCESS_EXIT",
            kind: "process_exit",
            message: format!("process exited with status {status}"),
            diagnostics: None,
            exit_code,
            stdout,
            stderr,
        }
    }
}

fn execute(arguments: Vec<OsString>) -> Result<String, CliError> {
    let mut arguments = arguments.into_iter().filter(|value| value != "--json");
    let command = arguments
        .next()
        .and_then(|value| value.into_string().ok())
        .ok_or_else(|| CliError::usage(usage()))?;
    let arguments = arguments.collect::<Vec<_>>();
    match command.as_str() {
        "validate" => validate_command(&arguments),
        "run" => launch::run(&arguments),
        "inspect" => inspect_command(&arguments),
        "bind" => bind_command(&arguments),
        "test-spec" => test_spec_command(&arguments),
        "test-component" => test_component_command(&arguments),
        "test-wasi" => test_wasi_command(&arguments),
        "login" => registry::login_command(&arguments),
        "logout" => registry::logout_command(&arguments),
        "push" => registry::push_command(&arguments),
        "pull" => registry::pull_command(&arguments),
        "namespace" => registry::namespace_command(&arguments),
        "volume" => volumes::command(&arguments),
        "upgrade" => upgrade::command(&arguments),
        "help" | "--help" | "-h" => Ok(usage()),
        "version" | "--version" | "-V" => Ok(format!("wasmd {}", env!("CARGO_PKG_VERSION"))),
        _ if looks_like_module(&command) => {
            let mut run_arguments = vec![OsString::from(command)];
            run_arguments.extend(arguments);
            launch::run(&run_arguments)
        }
        _ => Err(CliError::usage(format!(
            "unknown command {command:?}\n\n{}",
            usage()
        ))),
    }
}

fn looks_like_module(value: &str) -> bool {
    Path::new(value).extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("wasm") || extension.eq_ignore_ascii_case("wat")
    })
}

#[allow(clippy::too_many_lines)]
fn write_human_output(output: &str) -> io::Result<()> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(output) else {
        writeln!(io::stdout(), "{output}")?;
        return Ok(());
    };
    match value["command"].as_str() {
        Some("run") => {
            if let Some(stdout) = value["stdout"].as_str() {
                io::stdout().write_all(stdout.as_bytes())?;
            }
            if let Some(stderr) = value["stderr"].as_str() {
                io::stderr().write_all(stderr.as_bytes())?;
            }
            if let Some(results) = value["results"].as_array() {
                for result in results {
                    if let (Some(kind), Some(value)) =
                        (result["type"].as_str(), result.get("value"))
                    {
                        writeln!(io::stdout(), "{kind}:{value}")?;
                    } else {
                        writeln!(io::stdout(), "{result}")?;
                    }
                }
            }
        }
        Some("validate") => writeln!(
            io::stdout(),
            "Validated {} ({} bytes)",
            value["path"].as_str().unwrap_or("module"),
            value["bytes"].as_u64().unwrap_or(0)
        )?,
        Some("inspect") => write_inspect_human(&value)?,
        Some("bind") => writeln!(
            io::stdout(),
            "Bound component to WIT world {} ({} imports, {} exports)",
            value["world"].as_str().unwrap_or("unknown"),
            value["imports"].as_array().map_or(0, Vec::len),
            value["exports"].as_array().map_or(0, Vec::len),
        )?,
        Some("test-spec") => writeln!(
            io::stdout(),
            "Spec suite passed: {} directives in {} files",
            value["passed"].as_u64().unwrap_or(0),
            value["files"].as_u64().unwrap_or(0)
        )?,
        Some("test-component") => writeln!(
            io::stdout(),
            "Component Model synchronous suite passed: {} directives in {} files",
            value["passed"].as_u64().unwrap_or(0),
            value["files"].as_u64().unwrap_or(0)
        )?,
        Some("test-wasi") => writeln!(
            io::stdout(),
            "WASI Preview 1 suite: {} passed, {} host-limited, {} unsupported, 0 skipped",
            value["passed"].as_u64().unwrap_or(0),
            value["host_limited"].as_u64().unwrap_or(0),
            value["unsupported"].as_u64().unwrap_or(0)
        )?,
        Some("upgrade") => {
            let current = value["current_version"].as_str().unwrap_or("unknown");
            let latest = value["latest_version"].as_str().unwrap_or("unknown");
            if value["updated"].as_bool() == Some(true) {
                writeln!(io::stdout(), "Upgraded Wasmd {current} -> {latest}")?;
            } else {
                writeln!(
                    io::stdout(),
                    "Wasmd {current} is up to date (latest stable: {latest})."
                )?;
            }
        }
        Some("login") => writeln!(
            io::stdout(),
            "Login Succeeded: {}",
            value["registry"].as_str().unwrap_or("registry")
        )?,
        Some("logout") => writeln!(
            io::stdout(),
            "Removed credentials for {}",
            value["registry"].as_str().unwrap_or("registry")
        )?,
        Some("push") => {
            writeln!(
                io::stdout(),
                "{}: Pushed",
                value["reference"].as_str().unwrap_or("module")
            )?;
            writeln!(
                io::stdout(),
                "digest: {}",
                value["digest"].as_str().unwrap_or("unknown")
            )?;
        }
        Some("pull") => {
            writeln!(
                io::stdout(),
                "{}: Pulled",
                value["reference"].as_str().unwrap_or("module")
            )?;
            writeln!(
                io::stdout(),
                "digest: {}",
                value["digest"].as_str().unwrap_or("unknown")
            )?;
            writeln!(
                io::stdout(),
                "image cache: {}",
                value["output"].as_str().unwrap_or("unknown")
            )?;
        }
        Some("namespace") => {
            if value["action"].as_str() == Some("create") {
                writeln!(
                    io::stdout(),
                    "Created namespace {}",
                    value["namespace"].as_str().unwrap_or("namespace")
                )?;
            } else {
                serde_json::to_writer_pretty(io::stdout(), &value).map_err(io::Error::other)?;
                writeln!(io::stdout())?;
            }
        }
        _ => writeln!(io::stdout(), "{output}")?,
    }
    Ok(())
}

fn write_inspect_human(value: &serde_json::Value) -> io::Result<()> {
    if value["kind"].as_str() == Some("wit-package") {
        writeln!(
            io::stdout(),
            "WIT package: {}",
            value["root_package"].as_str().unwrap_or("unknown")
        )?;
        writeln!(
            io::stdout(),
            "Packages: {}, sources: {}, resolved types: {}",
            value["packages"].as_array().map_or(0, Vec::len),
            value["sources"].as_array().map_or(0, Vec::len),
            value["type_arena"].as_array().map_or(0, Vec::len),
        )?;
        writeln!(io::stdout(), "Validation: package graph resolved")?;
        return Ok(());
    }
    if value["kind"].as_str() == Some("component") {
        writeln!(
            io::stdout(),
            "Component: {}",
            value["path"].as_str().unwrap_or("component")
        )?;
        writeln!(
            io::stdout(),
            "Sections: {}, embedded Core modules: {}, nested components: {}",
            value["sections"].as_u64().unwrap_or(0),
            value["core_module_sections"].as_u64().unwrap_or(0),
            value["nested_components"].as_u64().unwrap_or(0)
        )?;
        writeln!(
            io::stdout(),
            "Validation: typed; types: {}, imports: {}, exports: {}, canonical functions: {}",
            value["definition_counts"]["types"].as_u64().unwrap_or(0),
            value["definition_counts"]["imports"].as_u64().unwrap_or(0),
            value["definition_counts"]["exports"].as_u64().unwrap_or(0),
            value["definition_counts"]["canonical_functions"]
                .as_u64()
                .unwrap_or(0),
        )?;
        writeln!(io::stdout(), "Execution: synchronous Canonical ABI (M15.5)")?;
        write_backend_coverage(value)?;
        return Ok(());
    }
    let feature_list = |field: &str| {
        let features = value[field]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>();
        if features.is_empty() {
            "none".to_owned()
        } else {
            features.join(", ")
        }
    };
    writeln!(
        io::stdout(),
        "Module: {}",
        value["path"].as_str().unwrap_or("module")
    )?;
    writeln!(
        io::stdout(),
        "Backend: {} (id {}, version {}, {})",
        value["backend"]["name"].as_str().unwrap_or("unknown"),
        value["backend"]["id"].as_u64().unwrap_or(0),
        value["backend"]["version"].as_u64().unwrap_or(0),
        if value["backend"]["portable"].as_bool() == Some(true) {
            "portable"
        } else {
            "target-specific"
        }
    )?;
    write_backend_coverage(value)?;
    writeln!(
        io::stdout(),
        "Metering version: {}",
        value["metering_version"].as_u64().unwrap_or(0)
    )?;
    writeln!(
        io::stdout(),
        "Required features: {}",
        feature_list("required_features")
    )?;
    writeln!(
        io::stdout(),
        "Enabled features: {}",
        feature_list("enabled_features")
    )?;
    writeln!(
        io::stdout(),
        "Types: {}, functions: {}, tables: {}, memories: {}, globals: {}, tags: {}",
        value["types"].as_u64().unwrap_or(0),
        value["functions"].as_u64().unwrap_or(0),
        value["tables"].as_u64().unwrap_or(0),
        value["memories"].as_u64().unwrap_or(0),
        value["globals"].as_u64().unwrap_or(0),
        value["tags"].as_u64().unwrap_or(0)
    )?;
    Ok(())
}

fn write_backend_coverage(value: &serde_json::Value) -> io::Result<()> {
    let coverage = &value["backend"]["coverage"];
    writeln!(
        io::stdout(),
        "Backend coverage: {} native, {} hybrid, {} interpreted, {} total ({} native instruction sites; {} runtime atomic sites)",
        coverage["native_functions"].as_u64().unwrap_or(0),
        coverage["hybrid_functions"].as_u64().unwrap_or(0),
        coverage["interpreted_functions"].as_u64().unwrap_or(0),
        coverage["total_functions"].as_u64().unwrap_or(0),
        coverage["native_instruction_sites"].as_u64().unwrap_or(0),
        coverage["runtime_atomic_sites"].as_u64().unwrap_or(0),
    )
}

fn validate_command(arguments: &[OsString]) -> Result<String, CliError> {
    let [path] = arguments else {
        return Err(CliError::usage(
            "usage: wasmd validate <module.wasm|component.wasm|source.wat|package.wit|wit-directory> [--json]",
        ));
    };
    let path = PathBuf::from(path);
    match compile_artifact_path(&path)? {
        CompiledArtifact::Module(module) => Ok(json!({
            "ok": true,
            "command": "validate",
            "kind": "core-module",
            "path": path,
            "bytes": module.bytes().len()
        })
        .to_string()),
        CompiledArtifact::Component(component) => Ok(json!({
            "ok": true,
            "command": "validate",
            "kind": "component",
            "validation": "typed",
            "path": path,
            "bytes": component.bytes().len()
        })
        .to_string()),
        CompiledArtifact::Wit(document) => Ok(json!({
            "ok": true,
            "command": "validate",
            "kind": "wit-package",
            "validation": "resolved",
            "path": path,
            "root_package": document.root_package,
            "packages": document.packages.len(),
            "types": document.types.len(),
        })
        .to_string()),
    }
}

fn inspect_command(arguments: &[OsString]) -> Result<String, CliError> {
    let [path] = arguments else {
        return Err(CliError::usage(
            "usage: wasmd inspect <module.wasm|component.wasm|source.wat|package.wit|wit-directory> [--json]",
        ));
    };
    let path = PathBuf::from(path);
    let artifact = compile_artifact_path(&path)?;
    if let CompiledArtifact::Wit(document) = &artifact {
        return Ok(inspect_wit(&path, document));
    }
    let CompiledArtifact::Module(module) = artifact else {
        let CompiledArtifact::Component(component) = artifact else {
            unreachable!();
        };
        return Ok(inspect_component(&path, &component));
    };
    let core = module.core();
    let required_features = module
        .required_features()
        .iter()
        .map(wasmd::WasmFeature::as_str)
        .collect::<Vec<_>>();
    let enabled_features = module
        .enabled_features()
        .iter()
        .map(wasmd::WasmFeature::as_str)
        .collect::<Vec<_>>();
    let backend = module.backend_metadata();
    let coverage = module.backend_coverage();
    let imports = core
        .imports
        .iter()
        .map(|import| {
            json!({
                "module": import.module,
                "name": import.name,
                "kind": import_kind(&import.description),
            })
        })
        .collect::<Vec<_>>();
    let exports = core
        .exports
        .iter()
        .map(|export| {
            json!({
                    "name": export.name,
            "kind": export_kind(export.description),
                })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "ok": true,
        "command": "inspect",
        "kind": "core-module",
        "path": path,
        "required_features": required_features,
        "enabled_features": enabled_features,
        "backend": {
            "name": backend.backend().as_str(),
            "id": backend.backend().id(),
            "version": backend.version(),
            "portable": backend.is_portable(),
            "native_code": backend.produces_native_code(),
            "coverage": {
                "total_functions": coverage.total_functions(),
                "native_functions": coverage.native_functions(),
                "hybrid_functions": coverage.hybrid_functions(),
                "interpreted_functions": coverage.interpreted_functions(),
                "native_instruction_sites": coverage.native_instruction_sites(),
                "runtime_atomic_sites": coverage.runtime_atomic_sites(),
            },
        },
        "metering_version": module.metering_version(),
        "types": core.types.len(),
        "functions": core.functions.len(),
        "tables": core.tables.len(),
        "memories": core.memories.len(),
        "globals": core.globals.len(),
        "tags": core.tags.len(),
        "elements": core.elements.len(),
        "data_segments": core.data.len(),
        "debug_metadata": inspect_debug_metadata(&module),
        "imports": imports,
        "exports": exports,
    })
    .to_string())
}

fn inspect_debug_metadata(module: &wasmd::Module) -> serde_json::Value {
    match module.debug_metadata(wasmd::DebugMetadataConfig::default()) {
        Ok(metadata) => json!({
            "ok": true,
            "module_name": metadata.module_name,
            "names": metadata.names.iter().map(|(kind, entries)| json!({
                "subsection_id": kind,
                "entries": entries.iter().map(|entry| json!({
                    "parent": entry.parent, "index": entry.index, "name": entry.name,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "producers": metadata.producers,
        }),
        Err(error) => json!({ "ok": false, "code": error.code,
            "custom_section_index": error.section_index, "data_offset": error.offset }),
    }
}

fn inspect_wit(path: &Path, document: &wasmd::WitDocument) -> String {
    let abi = wasmd::CanonicalAbi::new(document, wasmd::CanonicalAbiConfig::default());
    let packages = document
        .packages
        .iter()
        .map(|package| {
            json!({
                "name": package.name,
                "root": package.root,
                "namespace": package.namespace,
                "package": package.package,
                "version": package.version,
                "dependencies": package.dependencies,
                "interfaces": package.interfaces.iter().map(|interface| json!({
                    "name": interface.name,
                    "canonical_name": interface.canonical_name,
                    "dependencies": interface.dependencies,
                    "types": interface.types.iter().map(|ty| json!({
                        "name": ty.name,
                        "id": ty.id.0,
                    })).collect::<Vec<_>>(),
                    "functions": interface.functions.iter().map(|function| wit_function_json(abi, function)).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "worlds": package.worlds.iter().map(|world| json!({
                    "name": world.name,
                    "canonical_name": world.canonical_name,
                    "imports": world.imports.iter().map(|item| wit_world_item_json(abi, item)).collect::<Vec<_>>(),
                    "exports": world.exports.iter().map(|item| wit_world_item_json(abi, item)).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    let types = document
        .types
        .iter()
        .map(|ty| {
            json!({
                "id": ty.id.0,
                "name": ty.name,
                "owner": wit_type_owner_json(&ty.owner),
                "external_id": ty.external_id,
                "kind": ty.kind.as_str(),
                "definition": wit_type_definition_json(&ty.kind),
                "canonical_layout": canonical_layout_result_json(abi.layout(wasmd::WitType::Id(ty.id))),
                "flat_types": canonical_flat_result_json(abi.flatten(wasmd::WitType::Id(ty.id))),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "ok": true,
        "command": "inspect",
        "kind": "wit-package",
        "validation": "resolved",
        "path": path,
        "root_package": document.root_package,
        "sources": document.sources,
        "packages": packages,
        "type_arena": types,
        "canonical_abi": {
            "memory": abi.config().memory.as_str(),
            "string_encoding": abi.config().string_encoding.as_str(),
            "max_flat_params": wasmd::MAX_FLAT_PARAMS,
            "max_flat_async_params": wasmd::MAX_FLAT_ASYNC_PARAMS,
            "max_flat_results": wasmd::MAX_FLAT_RESULTS,
        },
    })
    .to_string()
}

fn wit_function_json(
    abi: wasmd::CanonicalAbi<'_>,
    function: &wasmd::WitFunction,
) -> serde_json::Value {
    json!({
        "name": function.name,
        "external_id": function.external_id,
        "kind": function.kind.as_str(),
        "async": function.async_,
        "resource": function.resource.map(|id| id.0),
        "params": function.params.iter().map(|param| json!({
            "name": param.name,
            "type": wit_type_json(param.ty),
        })).collect::<Vec<_>>(),
        "result": function.result.map(wit_type_json),
        "canonical_abi": {
            "lift": canonical_plan_result_json(abi.function_plan(function, wasmd::CanonicalCallDirection::Lift)),
            "lower": canonical_plan_result_json(abi.function_plan(function, wasmd::CanonicalCallDirection::Lower)),
        },
    })
}

fn canonical_core_types_json(types: &[wasmd::CanonicalCoreType]) -> Vec<&'static str> {
    types.iter().map(|ty| ty.as_str()).collect()
}

fn canonical_layout_json(layout: &wasmd::CanonicalLayout) -> serde_json::Value {
    json!({
        "size": layout.size,
        "align": layout.align,
        "field_offsets": layout.field_offsets,
        "payload_offset": layout.payload_offset,
        "discriminant_size": layout.discriminant_size,
    })
}

fn canonical_layout_result_json(
    result: Result<wasmd::CanonicalLayout, wasmd::CanonicalAbiError>,
) -> serde_json::Value {
    match result {
        Ok(layout) => canonical_layout_json(&layout),
        Err(error) => json!({ "unavailable": error.message() }),
    }
}

fn canonical_flat_result_json(
    result: Result<Vec<wasmd::CanonicalCoreType>, wasmd::CanonicalAbiError>,
) -> serde_json::Value {
    match result {
        Ok(types) => json!(canonical_core_types_json(&types)),
        Err(error) => json!({ "unavailable": error.message() }),
    }
}

fn canonical_plan_result_json(
    result: Result<wasmd::CanonicalFunctionPlan, wasmd::CanonicalAbiError>,
) -> serde_json::Value {
    match result {
        Ok(plan) => json!({
            "params": canonical_core_types_json(&plan.params),
            "results": canonical_core_types_json(&plan.results),
            "flat_params": canonical_core_types_json(&plan.flat_params),
            "flat_results": canonical_core_types_json(&plan.flat_results),
            "indirect_params": plan.indirect_params,
            "indirect_result": plan.indirect_result,
            "params_layout": plan.params_layout.as_ref().map(canonical_layout_json),
            "result_layout": plan.result_layout.as_ref().map(canonical_layout_json),
            "requires_memory": plan.requires_memory,
            "requires_realloc": plan.requires_realloc,
            "post_return_allowed": plan.post_return_allowed,
            "post_return_recommended": plan.post_return_recommended,
            "memory": plan.memory.as_str(),
            "string_encoding": plan.string_encoding.as_str(),
        }),
        Err(error) => json!({ "unavailable": error.message() }),
    }
}

fn wit_type_json(ty: wasmd::WitType) -> serde_json::Value {
    match ty {
        wasmd::WitType::Id(id) => json!({ "kind": "id", "id": id.0 }),
        primitive => json!({ "kind": primitive.as_str() }),
    }
}

fn wit_type_owner_json(owner: &wasmd::WitTypeOwner) -> serde_json::Value {
    match owner {
        wasmd::WitTypeOwner::Interface(name) => json!({ "kind": "interface", "name": name }),
        wasmd::WitTypeOwner::World(name) => json!({ "kind": "world", "name": name }),
        wasmd::WitTypeOwner::None => json!({ "kind": "none" }),
    }
}

#[allow(clippy::too_many_lines)]
fn wit_type_definition_json(kind: &wasmd::WitTypeDefinitionKind) -> serde_json::Value {
    match kind {
        wasmd::WitTypeDefinitionKind::Record(fields) => json!({
            "fields": fields.iter().map(|field| json!({
                "name": field.name,
                "type": wit_type_json(field.ty),
            })).collect::<Vec<_>>()
        }),
        wasmd::WitTypeDefinitionKind::Resource => json!({}),
        wasmd::WitTypeDefinitionKind::Own(id) | wasmd::WitTypeDefinitionKind::Borrow(id) => {
            json!({ "resource": id.0 })
        }
        wasmd::WitTypeDefinitionKind::Flags(flags) => json!({ "flags": flags }),
        wasmd::WitTypeDefinitionKind::Tuple(types) => json!({
            "types": types.iter().copied().map(wit_type_json).collect::<Vec<_>>()
        }),
        wasmd::WitTypeDefinitionKind::Variant(cases) => json!({
            "cases": cases.iter().map(|case| json!({
                "name": case.name,
                "type": case.ty.map(wit_type_json),
            })).collect::<Vec<_>>()
        }),
        wasmd::WitTypeDefinitionKind::Enum(cases) => json!({ "cases": cases }),
        wasmd::WitTypeDefinitionKind::Option(ty)
        | wasmd::WitTypeDefinitionKind::List(ty)
        | wasmd::WitTypeDefinitionKind::Alias(ty) => json!({ "type": wit_type_json(*ty) }),
        wasmd::WitTypeDefinitionKind::Result { ok, err } => json!({
            "ok": ok.map(wit_type_json),
            "err": err.map(wit_type_json),
        }),
        wasmd::WitTypeDefinitionKind::Map(key, value) => json!({
            "key": wit_type_json(*key),
            "value": wit_type_json(*value),
        }),
        wasmd::WitTypeDefinitionKind::FixedLengthList(ty, size) => json!({
            "type": wit_type_json(*ty),
            "size": size,
        }),
        wasmd::WitTypeDefinitionKind::Future(ty) | wasmd::WitTypeDefinitionKind::Stream(ty) => {
            json!({ "type": ty.map(wit_type_json) })
        }
        _ => json!({ "unsupported": true }),
    }
}

fn wit_world_item_json(
    abi: wasmd::CanonicalAbi<'_>,
    item: &wasmd::WitWorldItem,
) -> serde_json::Value {
    match &item.kind {
        wasmd::WitWorldItemKind::Interface(interface) => json!({
            "name": item.name,
            "external_id": item.external_id,
            "kind": "interface",
            "interface": interface,
        }),
        wasmd::WitWorldItemKind::Function(function) => json!({
            "name": item.name,
            "external_id": item.external_id,
            "kind": "function",
            "function": wit_function_json(abi, function),
        }),
        wasmd::WitWorldItemKind::Type(id) => json!({
            "name": item.name,
            "external_id": item.external_id,
            "kind": "type",
            "type": id.0,
        }),
    }
}

fn inspect_component(path: &Path, component: &wasmd::Component) -> String {
    let decoded = component.decoded();
    let metadata = component.metadata();
    let backend = component.backend_metadata();
    let coverage = component.backend_coverage();
    let sections = decoded
        .sections
        .iter()
        .map(|section| {
            json!({
                "kind": section.id.as_str(),
                "offset": section.offset,
                "payload_offset": section.payload_offset,
                "size": section.size,
                "name": section.custom_name,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "ok": true,
        "command": "inspect",
        "kind": "component",
        "backend": {
            "name": backend.backend().as_str(),
            "version": backend.version(),
            "coverage": {
                "total_functions": coverage.total_functions(),
                "native_functions": coverage.native_functions(),
                "hybrid_functions": coverage.hybrid_functions(),
                "interpreted_functions": coverage.interpreted_functions(),
                "native_instruction_sites": coverage.native_instruction_sites(),
                "runtime_atomic_sites": coverage.runtime_atomic_sites(),
            },
        },
        "validation": "typed",
        "path": path,
        "bytes": component.bytes().len(),
        "sections": decoded.sections.len(),
        "core_module_sections": decoded.section_count(wasmd::ComponentSectionId::CoreModule),
        "nested_components": decoded.nested_component_count(),
        "definition_counts": {
            "core_modules": metadata.counts.core_modules,
            "core_instances": metadata.counts.core_instances,
            "core_types": metadata.counts.core_types,
            "components": metadata.counts.components,
            "instances": metadata.counts.instances,
            "aliases": metadata.counts.aliases,
            "types": metadata.counts.types,
            "canonical_functions": metadata.counts.canonical_functions,
            "imports": metadata.counts.imports,
            "exports": metadata.counts.exports,
        },
        "imports": metadata.imports.iter().map(|import| json!({
            "name": import.name.name,
            "implements": import.name.implements,
            "external_id": import.name.external_id,
            "version_suffix": import.name.version_suffix,
            "kind": import.ty.kind().as_str(),
            "type": format!("{:?}", import.ty),
        })).collect::<Vec<_>>(),
        "exports": metadata.exports.iter().map(|export| json!({
            "name": export.name.name,
            "implements": export.name.implements,
            "external_id": export.name.external_id,
            "version_suffix": export.name.version_suffix,
            "kind": export.kind.as_str(),
            "index": export.index,
            "type": export.ty.map(|ty| format!("{ty:?}")),
        })).collect::<Vec<_>>(),
        "start": metadata.start.as_ref().map(|start| json!({
            "function": start.func_index,
            "arguments": start.arguments,
            "results": start.results,
        })),
        "section_details": sections,
    })
    .to_string()
}

fn bind_command(arguments: &[OsString]) -> Result<String, CliError> {
    let [component_path, wit_path, world_option, world] = arguments else {
        return Err(CliError::usage(
            "usage: wasmd bind <component.wasm|component.wat> <package.wit|wit-directory> --world <WORLD>",
        ));
    };
    if world_option != "--world" {
        return Err(CliError::usage("bind requires --world <WORLD>"));
    }
    let component_path = PathBuf::from(component_path);
    let wit_path = PathBuf::from(wit_path);
    let world = world.to_string_lossy();
    let engine = Engine::new(&Config::new().with_decoder_config(cli_decoder_config()));
    let bytes = encode_path(&component_path)?;
    if !wasmd::is_component_binary(&bytes) {
        return Err(CliError::input(format!(
            "{} is a Core module, not a component",
            component_path.display()
        )));
    }
    let component = engine.compile_component(bytes).map_err(compile_error)?;
    let document = engine.load_wit(&wit_path).map_err(compile_error)?;
    let binding = engine
        .bind_component_world(&component, &document, &world)
        .map_err(|error| component_execution_error(&error))?;
    let item = |item: &wasmd::ComponentWorldBindingItem| json!({"name": item.name, "component_name": item.component_name, "kind": item.kind.as_str()});
    Ok(json!({
        "ok": true,
        "command": "bind",
        "component": component_path,
        "wit": wit_path,
        "world": binding.world,
        "imports": binding.imports.iter().map(item).collect::<Vec<_>>(),
        "exports": binding.exports.iter().map(item).collect::<Vec<_>>(),
    })
    .to_string())
}

#[allow(clippy::too_many_lines)]
fn run_command(arguments: &[OsString]) -> Result<String, CliError> {
    run_command_inner(arguments)
}

#[allow(clippy::too_many_lines)]
fn run_command_inner(arguments: &[OsString]) -> Result<String, CliError> {
    let Some(path) = arguments.first() else {
        return Err(CliError::usage(
            "usage: wasmd run <module> [OPTIONS] [-- PROGRAM_ARGS...]",
        ));
    };
    let path = PathBuf::from(path);
    let mut invoke = None;
    let mut values = Vec::new();
    let mut fuel = None;
    let mut wasi = false;
    let mut wasi_preview1_requested = false;
    let mut wasi_02 = false;
    let mut wasi_03 = false;
    let mut wasi_arguments = Vec::new();
    let mut wasi_environment = Vec::new();
    let mut preopens = Vec::new();
    let mut deterministic = None;
    let mut timeout_ms = None;
    let mut diagnostics = diagnostics::Options::default();
    let mut metrics_options = metrics::Options::default();
    let mut runtime = RuntimeConfig::default();
    let mut index = 1;
    while index < arguments.len() {
        if metrics_options.parse(arguments, &mut index)? {
            continue;
        }
        if diagnostics.parse(arguments, &mut index)? {
            continue;
        }
        let option = arguments[index].to_string_lossy();
        if option == "--wasi" {
            wasi = true;
            wasi_preview1_requested = true;
            index += 1;
            continue;
        }
        if option == "--wasi-02" {
            wasi_02 = true;
            index += 1;
            continue;
        }
        if option == "--wasi-03" {
            wasi_03 = true;
            index += 1;
            continue;
        }
        if option == "--" {
            wasi = true;
            wasi_arguments.extend(
                arguments[index + 1..]
                    .iter()
                    .map(|value| value.to_string_lossy().into_owned()),
            );
            break;
        }
        if !option.starts_with('-') {
            wasi = true;
            wasi_arguments.extend(
                arguments[index..]
                    .iter()
                    .map(|value| value.to_string_lossy().into_owned()),
            );
            break;
        }
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| CliError::usage(format!("missing value for {option}")))?;
        match option.as_ref() {
            "--invoke" => invoke = Some(value.to_string_lossy().into_owned()),
            "--arg" => values.push(value.to_string_lossy().into_owned()),
            "--fuel" => {
                fuel = Some(
                    value
                        .to_string_lossy()
                        .parse::<u64>()
                        .map_err(|_| CliError::usage("fuel must be an unsigned integer"))?,
                );
            }
            "--wasi-arg" => {
                wasi = true;
                wasi_arguments.push(value.to_string_lossy().into_owned());
            }
            "--env" => {
                wasi = true;
                wasi_environment.push(value.to_string_lossy().into_owned());
            }
            "--dir" => {
                wasi = true;
                preopens.push(parse_preopen(&value.to_string_lossy())?);
            }
            "-v" | "--volume" => {
                wasi = true;
                let mount = volumes::parse(&value.to_string_lossy())?;
                volumes::create(std::slice::from_ref(&mount))?;
                preopens.push(mount);
            }
            "--deterministic" => {
                wasi = true;
                deterministic = Some(parse_deterministic(&value.to_string_lossy())?);
            }
            "--timeout-ms" => {
                timeout_ms = Some(parse_positive_u64("timeout-ms", &value.to_string_lossy())?);
            }
            "--max-memory-pages" => {
                runtime.max_memory_pages =
                    parse_positive_u32("max-memory-pages", &value.to_string_lossy())?;
            }
            "--max-table-elements" => {
                runtime.max_table_elements =
                    parse_positive_u32("max-table-elements", &value.to_string_lossy())?;
            }
            "--max-call-depth" => {
                runtime.max_call_depth =
                    parse_positive_u32("max-call-depth", &value.to_string_lossy())?;
            }
            "--max-value-stack" => {
                runtime.max_value_stack =
                    parse_positive_usize("max-value-stack", &value.to_string_lossy())?;
            }
            "--max-gc-objects" => {
                runtime.max_gc_objects =
                    parse_positive_usize("max-gc-objects", &value.to_string_lossy())?;
            }
            _ => return Err(CliError::usage(format!("unknown run option {option:?}"))),
        }
        index += 2;
    }
    diagnostics.validate()?;
    let metrics_session = metrics_options.start()?;
    let result = (|| {
        let engine = Engine::new(
            &Config::new()
                .with_observer(metrics_session.as_ref().map(metrics::Session::observer))
                .with_decoder_config(cli_decoder_config())
                .with_execution_locations(
                    diagnostics
                        .enabled()
                        .then(wasmd::ExecutionLocationConfig::default),
                )
                .with_runtime_config(runtime),
        );
        if is_wit_path(&path) {
            return Err(CliError::new(
                "WASMD_CLI_WIT_EXECUTION",
                "wit-execution",
                "WIT describes component interfaces and cannot be executed directly; use validate or inspect",
                EXIT_COMPILE,
            ));
        }
        let bytes = encode_path(&path)?;
        if wasmd::is_component_binary(&bytes) {
            if diagnostics.enabled() {
                return Err(CliError::usage(
                    "--backtrace/--coredump currently require a Core module; component-wide diagnostics are unsupported",
                ));
            }
            let component = engine.compile_component(&bytes).map_err(compile_error)?;
            let wasi_02_command = command_export_name(&component);
            let wasi_03_command = wasi_03_command_export_name(&component);
            let command_export = wasi_02_command.or(wasi_03_command);
            let automatic_command = invoke.is_none() && command_export.is_some();
            if automatic_command {
                // Rust 0.3 commands can also use the standard library's 0.2
                // interfaces. Both versions share the explicitly built context.
                wasi_02 |= wasi_02_command.is_some() || wasi_03_command.is_some();
                wasi_03 |= wasi_03_command.is_some();
            }
            if wasi_preview1_requested && !wasi_02 && !wasi_03 {
                return Err(CliError::usage(
                    "WASI Preview 1 options apply to Core modules; component WASI imports must be supplied through a ComponentLinker",
                ));
            }
            let wasi_context = if wasi_02 || wasi_03 {
                let mut builder = Wasi02Ctx::builder()
                    .argument(path.to_string_lossy())
                    .stdin_bytes(Vec::new())
                    .capture_stdout()
                    .capture_stderr()
                    .wall_clock()
                    .monotonic_clock();
                for argument in &wasi_arguments {
                    builder = builder.argument(argument);
                }
                for entry in &wasi_environment {
                    let (key, value) = entry
                        .split_once('=')
                        .ok_or_else(|| CliError::usage("--env requires KEY=VALUE"))?;
                    builder = builder.environment(key, value);
                }
                for (guest, host) in &preopens {
                    builder = builder.preopened_dir(host, guest);
                }
                if let Some((seed, clock)) = deterministic {
                    builder = builder.deterministic(seed).deterministic_clock(clock);
                }
                Some(Arc::new(
                    builder
                        .build()
                        .map_err(|error| CliError::input(error.to_string()))?,
                ))
            } else {
                None
            };
            return run_component(
                &engine,
                &component,
                invoke.as_deref().unwrap_or("_start"),
                if automatic_command {
                    command_export
                } else {
                    None
                },
                &values,
                fuel,
                timeout_ms,
                wasi_context.as_ref(),
                wasi_02,
                wasi_03,
            );
        }
        let invoke = invoke.unwrap_or_else(|| "_start".to_owned());
        let module = engine.compile(bytes).map_err(compile_error)?;
        let values = values
            .iter()
            .map(|value| parse_value(value))
            .collect::<Result<Vec<_>, _>>()?;
        if module
            .core()
            .imports
            .iter()
            .any(|import| import.module == "wasi_snapshot_preview1")
        {
            wasi = true;
        }
        let mut store = engine.new_store();
        store.set_backtrace_config(diagnostics.capture_config());
        if let Some(fuel) = fuel {
            store.set_fuel(fuel);
        }
        let mut linker = Linker::new();
        let wasi_context = if wasi {
            let mut builder = WasiCtx::builder().arg(path.to_string_lossy().as_bytes());
            for argument in wasi_arguments {
                builder = builder.arg(argument);
            }
            for entry in wasi_environment {
                let (key, value) = entry
                    .split_once('=')
                    .ok_or_else(|| CliError::usage("--env requires KEY=VALUE"))?;
                builder = builder.env(key, value);
            }
            for (guest, host) in preopens {
                builder = builder.preopened_dir(host, guest);
            }
            if let Some((seed, clock)) = deterministic {
                builder = builder.deterministic(seed, clock);
            }
            let context = Arc::new(
                builder
                    .build()
                    .map_err(|error| CliError::input(error.to_string()))?,
            );
            add_wasi_to_linker(&mut linker, &context);
            Some(context)
        } else {
            None
        };
        let instance = engine
            .instantiate(&module, &linker, &mut store)
            .map_err(|error| {
                diagnostics.attach(
                    CliError::new(
                        "WASMD_CLI_LINK",
                        "instantiation",
                        error.to_string(),
                        EXIT_LINK,
                    ),
                    &module,
                    &store,
                )
            })?;
        let timeout = timeout_ms.map(|milliseconds| {
            store.set_epoch_deadline(1);
            let (completed, receiver) = mpsc::channel();
            let timer_engine = engine.clone();
            let timer = std::thread::spawn(move || {
                if receiver
                    .recv_timeout(Duration::from_millis(milliseconds))
                    .is_err()
                {
                    let _ = timer_engine.increment_epoch();
                }
            });
            (completed, timer)
        });
        let invocation = instance.invoke(&mut store, &invoke, &values);
        if let Some((completed, timer)) = timeout {
            let _ = completed.send(());
            let _ = timer.join();
        }
        let results = match invocation {
            Ok(results) => results,
            Err(Trap::ProcessExit(0)) => Vec::new(),
            Err(Trap::ProcessExit(status)) => {
                let stdout = wasi_context
                    .as_ref()
                    .map(|context| String::from_utf8_lossy(&context.stdout()).into_owned());
                let stderr = wasi_context
                    .as_ref()
                    .map(|context| String::from_utf8_lossy(&context.stderr()).into_owned());
                return Err(CliError::process_exit(status, stdout, stderr));
            }
            Err(error) => {
                let guest_stderr = wasi_context
                    .as_ref()
                    .map(|context| String::from_utf8_lossy(&context.stderr()).into_owned())
                    .unwrap_or_default();
                let message = if guest_stderr.is_empty() {
                    error.to_string()
                } else {
                    format!("{error}; guest stderr:\n{guest_stderr}")
                };
                return Err(diagnostics.attach(
                    CliError::new("WASMD_CLI_TRAP", "trap", message, EXIT_TRAP),
                    &module,
                    &store,
                ));
            }
        };
        let stdout = wasi_context
            .as_ref()
            .map(|context| String::from_utf8_lossy(&context.stdout()).into_owned());
        let stderr = wasi_context
            .as_ref()
            .map(|context| String::from_utf8_lossy(&context.stderr()).into_owned());
        Ok(json!({
            "ok": true,
            "command": "run",
            "function": invoke,
            "results": results.iter().map(format_value).collect::<Vec<_>>(),
            "fuel_remaining": store.fuel(),
            "stdout": stdout,
            "stderr": stderr,
        })
        .to_string())
    })();
    if let Some(session) = metrics_session {
        // Explicit terminal export, including returned errors/process exit; never in Drop.
        if session.finish().is_err() {
            // Export failure must not replace guest output, trap, or process status.
            let _ = writeln!(
                io::stderr(),
                "{{\"warning\":{{\"code\":\"WASMD_METRICS_WRITE_FAILED\"}}}}"
            );
        }
    }
    result
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn run_component(
    engine: &Engine,
    component: &wasmd::Component,
    invoke: &str,
    command_export: Option<&str>,
    arguments: &[String],
    fuel: Option<u64>,
    timeout_ms: Option<u64>,
    wasi_context: Option<&Arc<Wasi02Ctx>>,
    wasi_02: bool,
    wasi_03: bool,
) -> Result<String, CliError> {
    let arguments = arguments
        .iter()
        .map(|value| parse_canonical_value(value))
        .collect::<Result<Vec<_>, _>>()?;
    let mut store = engine.new_store();
    if let Some(fuel) = fuel {
        store.set_fuel(fuel);
    }
    let mut linker = ComponentLinker::new();
    if let Some(context) = wasi_context {
        if wasi_02 {
            add_wasi_02_to_linker(&mut linker, context);
        }
        if wasi_03 {
            add_wasi_03_to_linker(&mut linker, context);
        }
    }
    let instance = engine
        .instantiate_component(component, &linker, &mut store)
        .map_err(|error| component_execution_error(&error))?;
    if command_export == wasi_03_command_export_name(component) {
        if let Some(export) = command_export {
            let run = instance
                .get_instance(export)
                .and_then(|command| command.get_func("run"))
                .ok_or_else(|| CliError::input("missing WASI command run function"))?;
            wasmd_wasi_02::validate_wasi_03_command(&run)
                .map_err(|error| component_execution_error(&error))?;
        }
    }
    let timeout = timeout_ms.map(|milliseconds| {
        store.set_epoch_deadline(1);
        let (completed, receiver) = mpsc::channel();
        let timer_engine = engine.clone();
        let timer = std::thread::spawn(move || {
            if receiver
                .recv_timeout(Duration::from_millis(milliseconds))
                .is_err()
            {
                let _ = timer_engine.increment_epoch();
            }
        });
        (completed, timer)
    });
    let invocation = if let Some(export) = command_export {
        let command = instance.get_instance(export).ok_or_else(|| {
            CliError::new(
                "WASMD_CLI_COMPONENT_LINK",
                "component-link",
                format!("missing command interface export `{export}`"),
                EXIT_LINK,
            )
        })?;
        command.invoke(&mut store, "run", &arguments)
    } else {
        instance.invoke(&mut store, invoke, &arguments)
    };
    if let Some((completed, timer)) = timeout {
        let _ = completed.send(());
        let _ = timer.join();
    }
    let stdout = wasi_context
        .and_then(|context| context.stdout_bytes())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    let stderr = wasi_context
        .and_then(|context| context.stderr_bytes())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    let result = match invocation {
        Ok(result) => result,
        Err(error) if error.kind() == ComponentExecutionErrorKind::ProcessExit => {
            return Err(CliError::process_exit(
                error.process_exit_status().unwrap_or(u32::from(u8::MAX)),
                stdout,
                stderr,
            ));
        }
        Err(error) => return Err(component_execution_error(&error)),
    };
    let result = if command_export.is_some() {
        match result {
            Some(CanonicalValue::Result {
                ok: true,
                payload: None,
            }) => None,
            Some(CanonicalValue::Result {
                ok: false,
                payload: None,
            }) => return Err(CliError::process_exit(1, stdout, stderr)),
            _ => {
                return Err(CliError::new(
                    "WASMD_CLI_COMPONENT_ABI",
                    "component-abi",
                    "wasi:cli/run.run returned a value other than result<_, _>",
                    EXIT_TRAP,
                ));
            }
        }
    } else {
        result
    };
    let results = result
        .as_ref()
        .map(format_canonical_value)
        .into_iter()
        .collect::<Vec<_>>();
    let function =
        command_export.map_or_else(|| invoke.to_owned(), |export| format!("{export}#run"));
    Ok(json!({
        "ok": true,
        "command": "run",
        "kind": "component",
        "function": function,
        "results": results,
        "fuel_remaining": store.fuel(),
        "stdout": stdout,
        "stderr": stderr,
    })
    .to_string())
}

fn component_execution_error(error: &wasmd::ComponentExecutionError) -> CliError {
    let (code, kind, exit) = match error.kind() {
        ComponentExecutionErrorKind::Link | ComponentExecutionErrorKind::InvalidIndex => {
            ("WASMD_CLI_COMPONENT_LINK", "component-link", EXIT_LINK)
        }
        ComponentExecutionErrorKind::Unsupported => (
            "WASMD_CLI_COMPONENT_UNSUPPORTED",
            "component-unsupported",
            EXIT_COMPILE,
        ),
        ComponentExecutionErrorKind::CanonicalAbi => {
            ("WASMD_CLI_COMPONENT_ABI", "component-abi", EXIT_TRAP)
        }
        ComponentExecutionErrorKind::ProcessExit => (
            "WASMD_CLI_PROCESS_EXIT",
            "process_exit",
            i32::try_from(error.process_exit_status().unwrap_or(u32::from(u8::MAX)))
                .unwrap_or(i32::from(u8::MAX)),
        ),
        ComponentExecutionErrorKind::Core
        | ComponentExecutionErrorKind::Resource
        | ComponentExecutionErrorKind::PostReturn => {
            ("WASMD_CLI_COMPONENT_TRAP", "component-trap", EXIT_TRAP)
        }
    };
    CliError::new(code, kind, error.to_string(), exit)
}

fn parse_positive_u64(name: &str, value: &str) -> Result<u64, CliError> {
    let value = value
        .parse::<u64>()
        .map_err(|_| CliError::usage(format!("{name} must be a positive integer")))?;
    if value == 0 {
        return Err(CliError::usage(format!(
            "{name} must be a positive integer"
        )));
    }
    Ok(value)
}

fn parse_positive_u32(name: &str, value: &str) -> Result<u32, CliError> {
    u32::try_from(parse_positive_u64(name, value)?)
        .map_err(|_| CliError::usage(format!("{name} exceeds u32 range")))
}

fn parse_positive_usize(name: &str, value: &str) -> Result<usize, CliError> {
    usize::try_from(parse_positive_u64(name, value)?)
        .map_err(|_| CliError::usage(format!("{name} exceeds platform range")))
}

fn test_spec_command(arguments: &[OsString]) -> Result<String, CliError> {
    let Some(root) = arguments.first() else {
        return Err(CliError::usage(
            "usage: wasmd test-spec <core-test-root> [--report PATH] [--json]",
        ));
    };
    let root = PathBuf::from(root);
    let mut report_path = None;
    if arguments.len() > 1 {
        if arguments.get(1).is_none_or(|value| value != "--report")
            || arguments.get(2).is_none()
            || arguments.len() != 3
        {
            return Err(CliError::usage(
                "usage: wasmd test-spec <core-test-root> [--report PATH] [--json]",
            ));
        }
        report_path = Some(PathBuf::from(&arguments[2]));
    }
    let report = wasmd_spec_test::run_suite(&root)
        .map_err(|error| CliError::new("WASMD_CLI_SPEC_INPUT", "spec", error, EXIT_INPUT))?;
    if let Some(path) = report_path {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| CliError::input(error.to_string()))?;
        }
        fs::write(&path, report.markdown()).map_err(|error| CliError::input(error.to_string()))?;
    }
    if report.failed() != 0 {
        return Err(CliError::new(
            "WASMD_CLI_SPEC_FAILED",
            "conformance",
            format!("{} directives failed", report.failed()),
            EXIT_SPEC,
        ));
    }
    Ok(json!({"ok": true, "command": "test-spec", "files": report.file_count(), "passed": report.passed(), "failed": 0, "skipped": 0}).to_string())
}

fn test_component_command(arguments: &[OsString]) -> Result<String, CliError> {
    let Some(root) = arguments.first() else {
        return Err(CliError::usage(
            "usage: wasmd test-component <component-model-test-root> --revision COMMIT [--async] [--filter PATTERN] [--report PATH] [--json]",
        ));
    };
    let root = PathBuf::from(root);
    let mut revision = None;
    let mut report_path = None;
    let mut filter = None;
    let mut async_profile = false;
    let mut index = 1;
    while index < arguments.len() {
        let option = arguments[index].to_string_lossy();
        if option == "--async" {
            async_profile = true;
            index += 1;
            continue;
        }
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| CliError::usage(format!("missing value for {option}")))?;
        match option.as_ref() {
            "--revision" => revision = Some(value.to_string_lossy().into_owned()),
            "--report" => report_path = Some(PathBuf::from(value)),
            "--filter" => filter = Some(value.to_string_lossy().into_owned()),
            _ => {
                return Err(CliError::usage(format!(
                    "unknown test-component option {option:?}"
                )));
            }
        }
        index += 2;
    }
    let revision = revision.ok_or_else(|| CliError::usage("--revision COMMIT is required"))?;
    if revision != wasmd_spec_test::component::COMPONENT_MODEL_REVISION {
        return Err(CliError::new(
            "WASMD_CLI_COMPONENT_REVISION",
            "component-conformance",
            format!(
                "Component Model revision mismatch: expected {}, got {revision}",
                wasmd_spec_test::component::COMPONENT_MODEL_REVISION
            ),
            EXIT_SPEC,
        ));
    }
    let profile = if async_profile {
        wasmd_spec_test::component::ComponentSuiteProfile::Async
    } else {
        wasmd_spec_test::component::ComponentSuiteProfile::Synchronous
    };
    let report = wasmd_spec_test::component::run_component_suite_profile_filtered(
        &root,
        profile,
        filter.as_deref(),
    )
    .map_err(|error| {
        CliError::new(
            "WASMD_CLI_COMPONENT_TEST",
            "component-conformance",
            error,
            EXIT_SPEC,
        )
    })?;
    if let Some(path) = report_path {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| CliError::input(error.to_string()))?;
        }
        fs::write(&path, report.markdown_named("Component Model"))
            .map_err(|error| CliError::input(error.to_string()))?;
    }
    if report.failed() != 0 {
        return Err(CliError::new(
            "WASMD_CLI_COMPONENT_FAILED",
            "component-conformance",
            format!("{} component directives failed", report.failed()),
            EXIT_SPEC,
        ));
    }
    Ok(json!({
        "ok": true,
        "command": "test-component",
        "profile": if async_profile { "async" } else { "synchronous" },
        "filter": filter,
        "revision": revision,
        "files": report.file_count(),
        "passed": report.passed(),
        "failed": 0,
        "disputed": report.disputed(),
        "skipped": 0,
        "async_profile": if async_profile { "active" } else { "M17" },
    })
    .to_string())
}

fn test_wasi_command(arguments: &[OsString]) -> Result<String, CliError> {
    let Some(root) = arguments.first() else {
        return Err(CliError::usage(
            "usage: wasmd test-wasi <wasi-testsuite-root> --revision COMMIT [--report PATH] [--json]",
        ));
    };
    let root = PathBuf::from(root);
    let mut revision = None;
    let mut report_path = None;
    let mut index = 1;
    while index < arguments.len() {
        let option = arguments[index].to_string_lossy();
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| CliError::usage(format!("missing value for {option}")))?;
        match option.as_ref() {
            "--revision" => revision = Some(value.to_string_lossy().into_owned()),
            "--report" => report_path = Some(PathBuf::from(value)),
            _ => {
                return Err(CliError::usage(format!(
                    "unknown test-wasi option {option:?}"
                )));
            }
        }
        index += 2;
    }
    let revision = revision.ok_or_else(|| CliError::usage("--revision COMMIT is required"))?;
    let report = wasmd_wasi_test::run_suite(&root, &revision).map_err(|error| {
        CliError::new("WASMD_CLI_WASI_TEST", "wasi_conformance", error, EXIT_SPEC)
    })?;
    if let Some(path) = report_path {
        fs::write(&path, report.markdown()).map_err(|error| {
            CliError::input(format!("cannot write report {}: {error}", path.display()))
        })?;
    }
    if report.failed() != 0 {
        return Err(CliError::new(
            "WASMD_CLI_WASI_CONFORMANCE",
            "wasi_conformance",
            format!(
                "WASI Preview 1 conformance failed: {} passed, {} failed, {} unsupported, 0 skipped",
                report.passed(),
                report.failed(),
                report.unsupported()
            ),
            EXIT_SPEC,
        ));
    }
    Ok(json!({
        "ok": true,
        "command": "test-wasi",
        "revision": revision,
        "tests": report.cases.len(),
        "passed": report.passed(),
        "failed": 0,
        "host_limited": report.host_limited(),
        "unsupported": report.unsupported(),
        "skipped": 0
    })
    .to_string())
}

enum CompiledArtifact {
    Module(Box<wasmd::Module>),
    Component(Box<wasmd::Component>),
    Wit(Box<wasmd::WitDocument>),
}

fn compile_artifact_path(path: &Path) -> Result<CompiledArtifact, CliError> {
    let engine = Engine::new(&Config::new().with_decoder_config(cli_decoder_config()));
    if is_wit_path(path) {
        return engine
            .load_wit(path)
            .map(Box::new)
            .map(CompiledArtifact::Wit)
            .map_err(compile_error);
    }
    let bytes = encode_path(path)?;
    if wasmd::is_component_binary(&bytes) {
        engine
            .compile_component(bytes)
            .map(Box::new)
            .map(CompiledArtifact::Component)
            .map_err(compile_error)
    } else {
        engine
            .compile(bytes)
            .map(|module| CompiledArtifact::Module(Box::new(module)))
            .map_err(compile_error)
    }
}

fn is_wit_path(path: &Path) -> bool {
    path.is_dir()
        || path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("wit"))
}

fn encode_path(path: &Path) -> Result<Vec<u8>, CliError> {
    let bytes =
        fs::read(path).map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("wat"))
    {
        let source = std::str::from_utf8(&bytes)
            .map_err(|error| CliError::input(format!("{}: {error}", path.display())))?;
        wasmd_text_bytes(source)
    } else {
        Ok(bytes)
    }
}

fn wasmd_text_bytes(source: &str) -> Result<Vec<u8>, CliError> {
    wasmd_text::encode(source).map_err(|error| {
        CliError::new("WASMD_CLI_COMPILE", "text", error.to_string(), EXIT_COMPILE)
    })
}

#[allow(clippy::needless_pass_by_value)]
fn compile_error(error: wasmd::Error) -> CliError {
    let kind = match error.kind() {
        ErrorKind::Text => "text",
        ErrorKind::Decode => "decode",
        ErrorKind::ComponentDecode => "component-decode",
        ErrorKind::ComponentValidation => "component-validation",
        ErrorKind::Wit => "wit",
        ErrorKind::Validation => "validation",
        ErrorKind::Cache => "cache",
        ErrorKind::Instantiation => "instantiation",
        _ => "compile",
    };
    CliError::new("WASMD_CLI_COMPILE", kind, error.to_string(), EXIT_COMPILE)
}

fn parse_preopen(value: &str) -> Result<(String, PathBuf), CliError> {
    let (guest, host) = value
        .split_once('=')
        .ok_or_else(|| CliError::usage("--dir requires GUEST=HOST"))?;
    if guest.is_empty() || host.is_empty() {
        return Err(CliError::usage("--dir requires non-empty GUEST=HOST"));
    }
    Ok((guest.to_owned(), PathBuf::from(host)))
}

fn parse_deterministic(value: &str) -> Result<(u64, u64), CliError> {
    let (seed, clock) = value
        .split_once(':')
        .ok_or_else(|| CliError::usage("--deterministic requires SEED:CLOCK_NANOS"))?;
    Ok((
        seed.parse()
            .map_err(|_| CliError::usage("invalid deterministic seed"))?,
        clock
            .parse()
            .map_err(|_| CliError::usage("invalid deterministic clock"))?,
    ))
}

fn parse_value(value: &str) -> Result<Value, CliError> {
    let (kind, value) = value
        .split_once(':')
        .ok_or_else(|| CliError::usage("argument must use TYPE:VALUE"))?;
    let invalid = || CliError::usage(format!("invalid {kind} argument {value:?}"));
    match kind {
        "i32" => value
            .parse::<i32>()
            .map(Value::from_i32)
            .map_err(|_| invalid()),
        "i64" => value
            .parse::<i64>()
            .map(Value::from_i64)
            .map_err(|_| invalid()),
        "f32" => value
            .parse::<f32>()
            .map(Value::from_f32)
            .map_err(|_| invalid()),
        "f64" => value
            .parse::<f64>()
            .map(Value::from_f64)
            .map_err(|_| invalid()),
        _ => Err(CliError::usage(format!(
            "unsupported argument type {kind:?}"
        ))),
    }
}

fn parse_canonical_value(value: &str) -> Result<CanonicalValue, CliError> {
    let (kind, value) = value
        .split_once(':')
        .ok_or_else(|| CliError::usage("component argument must use TYPE:VALUE"))?;
    let invalid = || CliError::usage(format!("invalid {kind} component argument {value:?}"));
    macro_rules! parse {
        ($variant:ident, $type:ty) => {
            value
                .parse::<$type>()
                .map(CanonicalValue::$variant)
                .map_err(|_| invalid())
        };
    }
    match kind {
        "bool" => parse!(Bool, bool),
        "u8" => parse!(U8, u8),
        "u16" => parse!(U16, u16),
        "u32" => parse!(U32, u32),
        "u64" => parse!(U64, u64),
        "s8" => parse!(S8, i8),
        "s16" => parse!(S16, i16),
        "s32" => parse!(S32, i32),
        "s64" => parse!(S64, i64),
        "f32" => parse!(F32, f32),
        "f64" => parse!(F64, f64),
        "char" => value
            .parse::<char>()
            .map(CanonicalValue::Char)
            .map_err(|_| invalid()),
        "string" => Ok(CanonicalValue::String(value.to_owned())),
        _ => Err(CliError::usage(format!(
            "unsupported component argument type {kind:?}"
        ))),
    }
}

fn format_value(value: &Value) -> serde_json::Value {
    match value {
        Value::I32(value) => {
            json!({"type": "i32", "value": i32::from_ne_bytes(value.to_ne_bytes())})
        }
        Value::I64(value) => {
            json!({"type": "i64", "value": i64::from_ne_bytes(value.to_ne_bytes())})
        }
        Value::F32(bits) => json!({"type": "f32", "bits": format!("0x{bits:08x}")}),
        Value::F64(bits) => json!({"type": "f64", "bits": format!("0x{bits:016x}")}),
        Value::V128(bytes) => json!({"type": "v128", "bytes": bytes}),
        value => json!({"type": "reference", "null": value.is_null_reference()}),
    }
}

#[allow(clippy::too_many_lines)]
fn format_canonical_value(value: &CanonicalValue) -> serde_json::Value {
    match value {
        CanonicalValue::Bool(value) => json!({"type": "bool", "value": value}),
        CanonicalValue::U8(value) => json!({"type": "u8", "value": value}),
        CanonicalValue::U16(value) => json!({"type": "u16", "value": value}),
        CanonicalValue::U32(value) => json!({"type": "u32", "value": value}),
        CanonicalValue::U64(value) => json!({"type": "u64", "value": value}),
        CanonicalValue::S8(value) => json!({"type": "s8", "value": value}),
        CanonicalValue::S16(value) => json!({"type": "s16", "value": value}),
        CanonicalValue::S32(value) => json!({"type": "s32", "value": value}),
        CanonicalValue::S64(value) => json!({"type": "s64", "value": value}),
        CanonicalValue::F32(value) => json!({"type": "f32", "value": value}),
        CanonicalValue::F64(value) => json!({"type": "f64", "value": value}),
        CanonicalValue::Char(value) => json!({"type": "char", "value": value.to_string()}),
        CanonicalValue::String(value) => json!({"type": "string", "value": value}),
        CanonicalValue::Record(fields) => json!({
            "type": "record",
            "value": fields.iter().map(|(name, value)| {
                (name.clone(), format_canonical_value(value))
            }).collect::<serde_json::Map<_, _>>()
        }),
        CanonicalValue::Tuple(values) => json!({
            "type": "tuple",
            "value": values.iter().map(format_canonical_value).collect::<Vec<_>>()
        }),
        CanonicalValue::Variant { case, payload } => json!({
            "type": "variant",
            "case": case,
            "value": payload.as_deref().map(format_canonical_value)
        }),
        CanonicalValue::Enum(case) => json!({"type": "enum", "value": case}),
        CanonicalValue::Option(payload) => json!({
            "type": "option",
            "value": payload.as_deref().map(format_canonical_value)
        }),
        CanonicalValue::Result { ok, payload } => json!({
            "type": "result",
            "ok": ok,
            "value": payload.as_deref().map(format_canonical_value)
        }),
        CanonicalValue::List(values) => json!({
            "type": "list",
            "value": values.iter().map(format_canonical_value).collect::<Vec<_>>()
        }),
        CanonicalValue::Map(entries) => json!({
            "type": "map",
            "value": entries.iter().map(|(key, value)| json!({
                "key": format_canonical_value(key),
                "value": format_canonical_value(value)
            })).collect::<Vec<_>>()
        }),
        CanonicalValue::Flags(flags) => json!({"type": "flags", "value": flags}),
        CanonicalValue::Own(value) => json!({"type": "own", "value": value}),
        CanonicalValue::Borrow(value) => json!({"type": "borrow", "value": value}),
        CanonicalValue::Future(value) => json!({"type": "future", "value": value}),
        CanonicalValue::Stream(value) => json!({"type": "stream", "value": value}),
        CanonicalValue::ErrorContext(value) => {
            json!({"type": "error-context", "value": value})
        }
        _ => json!({"type": "unknown", "value": format!("{value:?}")}),
    }
}

fn import_kind(description: &wasmd::ImportDescription) -> &'static str {
    match description {
        wasmd::ImportDescription::Function(_) => "function",
        wasmd::ImportDescription::Table(_) => "table",
        wasmd::ImportDescription::Memory(_) => "memory",
        wasmd::ImportDescription::Global(_) => "global",
        wasmd::ImportDescription::Tag(_) => "tag",
    }
}

fn export_kind(description: wasmd::ExportDescription) -> &'static str {
    match description {
        wasmd::ExportDescription::Function(_) => "function",
        wasmd::ExportDescription::Table(_) => "table",
        wasmd::ExportDescription::Memory(_) => "memory",
        wasmd::ExportDescription::Global(_) => "global",
        wasmd::ExportDescription::Tag(_) => "tag",
    }
}

fn usage() -> String {
    concat!(
        "Wasmd WebAssembly runtime\n\nUsage:\n",
        "  wasmd <module.wasm|module.wat> [OPTIONS] [-- PROGRAM_ARGS...]\n",
        "  wasmd run [OPTIONS] <module|namespace/package[:version]> [OPTIONS] [-- PROGRAM_ARGS...]\n",
        "  wasmd volume create <NAME> | inspect <NAME> | ls\n",
        "  wasmd validate <module-component-or-wit> [--json]\n",
        "  wasmd inspect <module-component-or-wit> [--json]\n",
        "  wasmd bind <component> <wit-package> --world <WORLD> [--json]\n",
        "  wasmd upgrade [--json]\n",
        "  wasmd login [REGISTRY] [--token-stdin]\n",
        "  wasmd logout [REGISTRY]\n",
        "  wasmd namespace create <NAME> [--description TEXT] [--registry URL]\n",
        "  wasmd namespace inspect <NAME> [--registry URL]\n",
        "  wasmd push <module.wasm> <namespace/package:version> [OPTIONS]\n",
        "  wasmd pull <namespace/package[:version]> [OPTIONS]\n",
        "  wasmd test-spec <core-test-root> [--report PATH] [--json]\n",
        "  wasmd test-component <test-root> --revision COMMIT [--async] [--filter PATTERN] [--report PATH] [--json]\n",
        "  wasmd test-wasi <wasi-testsuite-root> --revision COMMIT [--report PATH] [--json]\n\n",
        "HTTP run options (automatically detected for HTTP components):\n",
        "  -p, --publish [IP:]HOST:GUEST  Publish TCP handler (default: 0.0.0.0:8080)\n",
        "  -v, --volume NAME:/path    Persistent named volume (repeatable; HOST_PATH also accepted)\n",
        "                            HTTP services get a persistent /data volume by default\n",
        "  --env KEY=VALUE            Explicit guest environment capability\n",
        "  --inherit-env KEY          Grant one value from the host environment\n",
        "  --max-body-bytes N         Maximum HTTP request/response body\n",
        "  --max-header-bytes N       Maximum aggregate HTTP header bytes\n",
        "  --fuel N                   Per-request instruction fuel limit\n",
        "  --timeout-ms N             Guest initialization/handler deadline (not HTTP I/O)\n",
        "  --allow-http AUTHORITY     Grant outgoing HTTP to one authority (repeatable)\n",
        "  --lifecycle MODE           fresh (default), pool, or snapshot (pool fallback)\n",
        "  --workers N                Concurrent request workers, 1..256 (default: 1)\n",
        "  --queue-capacity N         Pending request capacity (default: 16); full = 503\n",
        "  --pool-max-instances N     Live Core reservations, including Component internals (128)\n",
        "  --pool-max-bytes N         Aggregate defined memory/table growth capacity (1 GiB)\n",
        "  --pool-idle-memory-bytes N Scrubbed idle linear-memory capacity (64 MiB)\n",
        "  --snapshot-max-bytes N     Aggregate logical image payload (64 MiB)\n",
        "  --snapshot-max-entries N   Cached module identities, including fallbacks (128)\n",
        "  --lifecycle-metrics on|off Per-completed-request JSON counters to stderr (off)\n\n",
        "Registry options:\n",
        "  --registry URL             Select a registry (default: https://hub.wasmd.com)\n",
        "  --token-stdin              Read login token from standard input\n",
        "                             Pull stores images in WASMD_CONFIG/images (default: ~/.wasmd/images)\n",
        "  --artifact NAME            Artifact name (default: module or first Wasm artifact)\n",
        "  --readme PATH              Push overview from this UTF-8 Markdown file (default: repository README.md)\n",
        "  --no-readme                Push without changing the package overview\n",
        "  --force                    Re-download an already cached image\n",
        "  --description TEXT         Namespace/package description\n",
        "  --license SPDX             SPDX license expression for push\n",
        "  --repository URL           Source repository URL for push\n\n",
        "Run options:\n",
        "  --invoke NAME              Invoke an export (default: wasi:cli/run or _start)\n",
        "  --arg TYPE:VALUE           Core or scalar/string component argument\n",
        "  --fuel N                   Instruction fuel limit\n",
        "  --timeout-ms N             Wall-clock execution deadline\n",
        "  --max-memory-pages N       Per-memory page limit\n",
        "  --max-table-elements N     Per-table element limit\n",
        "  --max-call-depth N         Wasm call depth limit\n",
        "  --max-value-stack N        Operand stack value limit\n",
        "  --max-gc-objects N         Live GC object limit\n",
        "  --backtrace                Core failure trace (numeric coordinates by default)\n",
        "  --metrics PATH             Write a new bounded run snapshot JSON (never overwrite)\n",
        "  --metrics-events N         Lifetime event budget, 0..10000000 (default: 100000)\n",
        "  --debug-names              Opt in to untrusted function/source labels\n",
        "  --backtrace-frames N       Retained inner frames, 0..1024 (default: 128)\n",
        "  --diagnostic-bytes N       Diagnostic JSON bytes, 512..1048576 (default: 65536)\n",
        "  --coredump PATH            Create a redacted partial Wasm dump; never overwrite\n",
        "  --coredump-bytes N         Dump byte ceiling, 0..16777216 (default: 65536)\n",
        "  --wasi                     Enable WASI explicitly (auto-detected for WASI modules)\n",
        "  --wasi-02                  Link stable WASI 0.2 component imports\n",
        "  --wasi-03                  Link WASI 0.3.0 / 0.3.1 host-profile imports\n",
        "  --env KEY=VALUE            Grant one environment variable\n",
        "  --dir GUEST=HOST           Preopen one host directory\n",
        "  --deterministic SEED:CLOCK Deterministic random and clock sources\n",
        "  --json                     Emit the stable machine-readable envelope",
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::execute;
    use std::{ffi::OsString, fs};

    #[test]
    fn cli_validate_inspect_run_and_test_spec() {
        let root = std::env::temp_dir().join(format!("wasmd-m9-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let wat = root.join("answer.wat");
        fs::write(
            &wat,
            "(module (func (export \"answer\") (result i32) i32.const 42))",
        )
        .unwrap();
        let args = |values: &[&str]| values.iter().map(OsString::from).collect();
        assert!(
            execute(args(&["validate", wat.to_str().unwrap()]))
                .unwrap()
                .contains("\"ok\":true")
        );
        assert!(
            execute(args(&["inspect", wat.to_str().unwrap()]))
                .unwrap()
                .contains("answer")
        );
        assert!(
            execute(args(&["run", wat.to_str().unwrap(), "--invoke", "answer"]))
                .unwrap()
                .contains("42")
        );
        let component = root.join("add-component.wat");
        fs::write(
            &component,
            r#"(component
                (core module $m
                    (func (export "add") (param i32 i32) (result i32)
                        local.get 0 local.get 1 i32.add))
                (core instance $i (instantiate $m))
                (alias core export $i "add" (core func $add))
                (type $t (func (param "left" u32) (param "right" u32) (result u32)))
                (func $add (type $t) (canon lift (core func $add)))
                (export "add" (func $add)))"#,
        )
        .unwrap();
        let component_output = execute(args(&[
            "run",
            component.to_str().unwrap(),
            "--invoke",
            "add",
            "--arg",
            "u32:20",
            "--arg",
            "u32:22",
        ]))
        .unwrap();
        assert!(component_output.contains("\"kind\":\"component\""));
        assert!(component_output.contains("\"value\":42"));
        let wit_path = root.join("calculator.wit");
        fs::write(
            &wit_path,
            "package test:math; world calculator { export add: func(left: u32, right: u32) -> u32; }",
        )
        .unwrap();
        let binding = execute(args(&[
            "bind",
            component.to_str().unwrap(),
            wit_path.to_str().unwrap(),
            "--world",
            "calculator",
        ]))
        .unwrap();
        assert!(binding.contains("test:math/calculator"));
        assert!(binding.contains("\"name\":\"add\""));
        let spec_script = root.join("smoke.wast");
        fs::write(&spec_script, "(module (func (export \"answer\") (result i32) i32.const 42)) (assert_return (invoke \"answer\") (i32.const 42))").unwrap();
        assert!(
            execute(args(&["test-spec", spec_script.to_str().unwrap()]))
                .unwrap()
                .contains("\"failed\":0")
        );
        fs::remove_dir_all(root).unwrap();
    }
}
