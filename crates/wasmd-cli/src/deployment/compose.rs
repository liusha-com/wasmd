//! Compose-style project entry points over the same supervisor as up and down.
use super::{Mode, Options, manifest, processes};
use crate::CliError;
use std::{
    collections::{BTreeSet, VecDeque},
    ffi::OsString,
    fs::File,
    io::{self, BufRead, BufReader, Write},
    path::Path,
    thread,
    time::Duration,
};

const HELP: &str = "\
Usage: wasmd compose [-f FILE] [COMMAND] [OPTIONS]

  build [--target TARGET] [SERVICE...]  Build for wasm32-wasip3 (default) or wasm32-wasip2
  up [-d, --detach] [--build]        Start and stream logs, or use -d to start or update in the background
  down [--remove]                    Stop and remove services. --remove also deletes unused project volumes
  ps [-a, --all] [-q, --quiet] [--json]  List project instances. --all includes stopped instances, --quiet prints IDs
  logs [-f, --follow] [--tail N] [SERVICE...]  Show or follow service logs
  config [--services]                Validate and render configuration or list services

The default file is wasmd.yaml. Place -f FILE before logs to select a project.";

pub(crate) fn compose(args: &[OsString], json: bool) -> Result<String, CliError> {
    let mut offset = 0;
    if args.first().is_some_and(|a| a == "-f" || a == "--file") {
        if args.len() < 2 {
            return Err(CliError::usage("--file requires a path"));
        }
        offset = 2;
    }
    let action = args.get(offset).and_then(|a| a.to_str());
    if matches!(action, Some("--help" | "-h" | "help")) {
        return Ok(HELP.to_owned());
    }
    if matches!(action, None | Some("-d" | "--detach" | "--build")) {
        return super::up(args, json);
    }
    let mut options = args[..offset].to_vec();
    let rest = &args[offset + 1..];
    if action == Some("logs") {
        return logs(&mut options, rest, json);
    }
    options.extend_from_slice(rest);
    match action {
        Some("build") => super::build(&options, json),
        Some("up") => super::up(&options, json),
        Some("down") => super::down(&options),
        Some("ps") => {
            let options = Options::parse(&options, Mode::Ps)?;
            options.ps.run(Some(&options.file), json)
        }
        Some("config") => {
            let services = rest.iter().any(|a| a == "--services");
            if services {
                options.retain(|a| a != "--services");
            }
            let path = Options::parse(&options, Mode::FileOnly)?.manifest()?;
            manifest::config(&path, services, json)
        }
        _ => Err(CliError::usage(HELP)),
    }
}

fn logs(options: &mut Vec<OsString>, rest: &[OsString], json: bool) -> Result<String, CliError> {
    let mut args = rest.iter();
    let mut follow = false;
    let mut tail = None;
    let mut names = Vec::new();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-f" | "--follow") => follow = true,
            Some("--file") => {
                options.push(arg.clone());
                options.push(
                    args.next()
                        .ok_or_else(|| CliError::usage("--file requires a path"))?
                        .clone(),
                );
            }
            Some("--tail") => {
                tail = Some(
                    args.next()
                        .and_then(|n| n.to_str())
                        .and_then(|n| n.parse::<usize>().ok())
                        .ok_or_else(|| CliError::usage("--tail requires a nonnegative integer"))?,
                );
            }
            Some(name) if manifest::valid_name(name) => names.push(name.to_owned()),
            _ => {
                return Err(CliError::usage(
                    "expected logs [-f] [--tail N] [SERVICE...]",
                ));
            }
        }
    }
    let path = Options::parse(options, Mode::FileOnly)?.file;
    let dir = processes::project_dir(&path).map_err(CliError::input)?;
    let mut services: BTreeSet<_> = processes::status(&path)
        .map_err(CliError::input)?
        .into_keys()
        .collect();
    if services.is_empty() {
        // After down the service records are gone, but the logs remain.
        services = processes::logged_services(&dir).map_err(CliError::input)?;
    }
    if names.is_empty() {
        names.extend(services.iter().cloned());
    }
    let mut streams = Vec::new();
    for name in names {
        if !manifest::valid_name(&name) || !services.contains(&name) {
            return Err(CliError::usage(format!(
                "unknown deployment service {name}"
            )));
        }
        let file = processes::service_log(&dir, &name);
        streams.push((name, file, None));
    }
    let mut output = io::stdout().lock();
    loop {
        let running = follow && processes::is_running(&path).map_err(CliError::input)?;
        for (name, file, reader) in &mut streams {
            let first = reader.is_none();
            if first {
                *reader = open_log(file)?;
            }
            if let Some(log) = reader {
                read_lines(
                    log,
                    name,
                    if first { tail } else { None },
                    json,
                    &mut output,
                )
                .map_err(|err| CliError::input(err.to_string()))?;
            }
        }
        output
            .flush()
            .map_err(|err| CliError::input(err.to_string()))?;
        if !running || streams.is_empty() {
            return Ok(String::new());
        }
        thread::sleep(Duration::from_millis(120));
    }
}

fn open_log(path: &Path) -> Result<Option<BufReader<File>>, CliError> {
    match File::open(path) {
        Ok(file) => Ok(Some(BufReader::new(file))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(CliError::input(format!("{}: {err}", path.display()))),
    }
}

fn read_lines(
    reader: &mut BufReader<File>,
    name: &str,
    tail: Option<usize>,
    json: bool,
    out: &mut impl Write,
) -> io::Result<()> {
    let mut last = VecDeque::new();
    let mut emit = |line: &[u8]| {
        let line = String::from_utf8_lossy(line);
        let message = line.trim_end_matches(['\r', '\n']);
        if json {
            writeln!(
                out,
                "{}",
                serde_json::json!({"service":name,"message":message})
            )
        } else {
            writeln!(out, "{name} | {message}")
        }
    };
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? > 0 {
        if let Some(n) = tail {
            last.push_back(std::mem::take(&mut line));
            if last.len() > n {
                last.pop_front();
            }
        } else {
            emit(&line)?;
            line.clear();
        }
    }
    for line in last {
        emit(&line)?;
    }
    Ok(())
}
