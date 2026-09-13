//! Shared local/package entry point for commands and HTTP services.
use crate::CliError;
use std::{ffi::OsString, path::Path};

pub(crate) fn run(arguments: &[OsString]) -> Result<String, CliError> {
    let mut target = None;
    let mut options = Vec::new();
    let mut registry = None;
    let mut service = false;
    let mut index = 0;
    while index < arguments.len() {
        let option = arguments[index].to_string_lossy();
        if option == "--" {
            options.extend_from_slice(&arguments[index..]);
            break;
        }
        if !option.starts_with('-') {
            if target.is_none() {
                target = Some(arguments[index].clone());
                index += 1;
                continue;
            }
            options.extend_from_slice(&arguments[index..]);
            break;
        }
        if matches!(option.as_ref(), "--listen" | "--data") {
            return Err(CliError::usage(
                "use -p HOST_PORT:GUEST_PORT and -v NAME:/data instead of --listen/--data",
            ));
        }
        service |= matches!(
            option.as_ref(),
            "-p" | "--publish"
                | "--workers"
                | "--queue-capacity"
                | "--max-body-bytes"
                | "--max-header-bytes"
                | "--lifecycle"
                | "--lifecycle-metrics"
                | "--pool-max-instances"
                | "--pool-max-bytes"
                | "--pool-idle-memory-bytes"
                | "--snapshot-max-bytes"
                | "--snapshot-max-entries"
                | "--allow-http"
        );
        let flag = matches!(
            option.as_ref(),
            "--wasi" | "--wasi-02" | "--wasi-03" | "--backtrace" | "--debug-names"
        );
        if flag {
            options.push(arguments[index].clone());
            index += 1;
            continue;
        }
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| CliError::usage(format!("missing value for {option}")))?;
        if option == "--registry" {
            registry = Some(value.to_string_lossy().into_owned());
        } else {
            options.extend_from_slice(&arguments[index..index + 2]);
        }
        index += 2;
    }
    let target = target.ok_or_else(|| {
        CliError::usage("usage: wasmd run [OPTIONS] <module|namespace/package[:version]> [OPTIONS]")
    })?;
    let text = target.to_string_lossy();
    let local = Path::new(&target).exists()
        || crate::looks_like_module(&text)
        || Path::new(&target).is_absolute()
        || text.starts_with('.')
        || !text.contains('/');
    let (path, identity) = if local {
        let path = std::path::PathBuf::from(&target);
        let identity = std::fs::canonicalize(&path)
            .unwrap_or_else(|_| path.clone())
            .to_string_lossy()
            .into_owned();
        (path, identity)
    } else {
        crate::registry::resolve_run(&text, registry.as_deref())?
    };
    if !service && !options.iter().any(|option| option == "--invoke") {
        service = is_http(&path);
    }
    let mut args = vec![path.into_os_string()];
    args.extend(options);
    if service {
        crate::server::run_service(&args, &identity)
    } else {
        crate::run_command(&args)
    }
}

fn is_http(path: &Path) -> bool {
    // Detection is best effort; the command runner retains its existing diagnostics.
    let Ok(bytes) = crate::encode_path(path) else {
        return false;
    };
    if !wasmd::is_component_binary(&bytes) {
        return false;
    }
    let engine =
        wasmd::Engine::new(&wasmd::Config::new().with_decoder_config(crate::cli_decoder_config()));
    let Ok(component) = engine.compile_component(&bytes) else {
        return false;
    };
    component
        .exports()
        .iter()
        .any(|export| export.name.name.starts_with("wasi:http/incoming-handler@"))
        || wasmd_wasi_03::handler_export_name(&component).is_some()
}

#[cfg(test)]
mod tests {
    #[test]
    fn detects_http_components_without_publish_flag() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        assert!(super::is_http(
            &root.join("component/wasi02-http-no-response.wat")
        ));
        assert!(!super::is_http(&root.join("add.wat")));
        assert!(!super::is_http(&root.join("component/wasi031-command.wat")));
    }
}
