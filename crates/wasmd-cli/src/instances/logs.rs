//! Stream instance and Compose logs without collecting the full history.
use super::{Instance, Origin, list, resolve, standalone};
use crate::{
    CliError,
    deployment::{manifest, processes},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File},
    io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const HELP: &str = "\
Usage: wasmd logs [-f|--follow] [--tail N] [--json] [TARGET...]

Show logs for all instances in wasmd ps -a, or select by ID, unique ID
prefix, name or project/service. Includes standalone runs and node workloads.
  -f, --follow  Stream new lines until the selected instances exit
      --tail N  Start with the last N lines per instance (0 for new lines only)
      --json    Write one JSON object per line";

pub(crate) fn tail_count(value: Option<&str>) -> Result<usize, CliError> {
    value
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| CliError::usage("--tail requires a nonnegative integer"))
}

pub(crate) fn command(args: &[OsString], json: bool) -> Result<String, CliError> {
    let mut follow = false;
    let mut tail = None;
    let mut targets = Vec::new();
    let mut positional = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let arg = arg
            .to_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CliError::usage(HELP))?;
        match arg {
            _ if positional || !arg.starts_with('-') => targets.push(arg),
            "--" => positional = true,
            "-h" | "--help" => return Ok(HELP.into()),
            "-f" | "--follow" => follow = true,
            "--tail" => tail = Some(tail_count(args.next().and_then(|s| s.to_str()))?),
            _ if arg.starts_with("--tail=") => {
                tail = Some(tail_count(arg.strip_prefix("--tail="))?);
            }
            _ => {
                return Err(CliError::usage(format!(
                    "unexpected logs option {arg:?}\n{HELP}"
                )));
            }
        }
    }
    let mut rows = list()?;
    rows.sort_by(|(a, _), (b, _)| (&a.project, &a.name, &a.id).cmp(&(&b.project, &b.name, &b.id)));
    // Resolve every target before emitting any output.
    let mut streams = Vec::new();
    if targets.is_empty() {
        for (item, origin) in &rows {
            streams.push(Stream::instance(item, origin)?);
        }
    } else {
        let mut seen = BTreeSet::new();
        for target in targets {
            let (item, origin) = resolve(&rows, target)?;
            if seen.insert(&item.id) {
                streams.push(Stream::instance(item, origin)?);
            }
        }
    }
    show(streams, None, follow, tail, json)
}

pub(crate) struct Stream<'a> {
    name: &'a str,
    file: PathBuf,
    instance: Option<(&'a Instance, &'a Origin)>,
    reader: Option<BufReader<File>>,
    partial: Vec<u8>,
}

impl<'a> Stream<'a> {
    pub(crate) fn service(name: &'a str, file: PathBuf) -> Self {
        Self {
            name,
            file,
            instance: None,
            reader: None,
            partial: Vec::new(),
        }
    }

    fn instance(item: &'a Instance, origin: &'a Origin) -> Result<Self, CliError> {
        let file = match origin {
            Origin::Standalone(path) => path.with_extension("log"),
            Origin::Project(dir) => {
                if !manifest::valid_name(&item.name) {
                    return Err(CliError::input("invalid service name in deployment status"));
                }
                processes::service_log(dir, &item.name)
            }
        };
        Ok(Self {
            instance: Some((item, origin)),
            ..Self::service(&item.name, file)
        })
    }

    fn read(
        &mut self,
        tail: Option<usize>,
        following: bool,
        json: bool,
        out: &mut impl Write,
    ) -> io::Result<()> {
        if self.reader.is_none() {
            let metadata = match fs::symlink_metadata(&self.file) {
                Ok(metadata) => metadata,
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(err),
            };
            if !metadata.is_file() {
                return Err(io::Error::other("expected a regular log file"));
            }
            let mut file = File::open(&self.file)?;
            let start = self
                .instance
                .and_then(|(item, _)| item.log_start)
                .unwrap_or(0);
            seek_tail(&mut file, start, tail)?;
            self.reader = Some(BufReader::new(file));
        }
        let reader = self.reader.as_mut().expect("open log");
        let mut emit = |line: &[u8]| {
            let line = String::from_utf8_lossy(line);
            let message = line.trim_end_matches(['\r', '\n']);
            match self.instance {
                Some((item, _)) if json => writeln!(
                    out,
                    "{}",
                    serde_json::json!({
                        "id":item.id, "name":item.name, "project":item.project, "message":message
                    })
                ),
                Some((item, _)) => {
                    write!(out, "{} ", item.id)?;
                    if let Some(project) = &item.project {
                        write!(out, "{project}/")?;
                    }
                    writeln!(out, "{} | {message}", item.name)
                }
                None if json => writeln!(
                    out,
                    "{}",
                    serde_json::json!({"service":self.name,"message":message})
                ),
                None => writeln!(out, "{} | {message}", self.name),
            }
        };
        // Limit a pass to the current length so a busy writer cannot starve peers.
        let available = reader
            .get_ref()
            .metadata()?
            .len()
            .saturating_sub(reader.stream_position()?);
        let mut chunk = reader.take(available);
        while chunk.read_until(b'\n', &mut self.partial)? != 0 {
            if self.partial.ends_with(b"\n") {
                emit(&self.partial)?;
                self.partial.clear();
            }
        }
        if !following && !self.partial.is_empty() {
            emit(&self.partial)?;
            self.partial.clear();
        }
        Ok(())
    }
}

// Search backwards in blocks. A trailing newline terminates the last line,
// and an instance must never read into an earlier generation of its service.
fn seek_tail(file: &mut File, start: u64, tail: Option<usize>) -> io::Result<()> {
    let mut pos = file.metadata()?.len();
    let start = start.min(pos);
    if let Some(mut count) = tail {
        let mut buf = [0; 8192];
        let end = pos;
        'search: while pos > start && count != 0 {
            let len = usize::try_from((pos - start).min(buf.len() as u64)).unwrap();
            pos -= len as u64;
            file.seek(SeekFrom::Start(pos))?;
            file.read_exact(&mut buf[..len])?;
            for i in (0..len).rev() {
                if buf[i] == b'\n' && pos + i as u64 + 1 < end {
                    count -= 1;
                    if count == 0 {
                        pos += i as u64 + 1;
                        break 'search;
                    }
                }
            }
        }
    } else {
        pos = start;
    }
    file.seek(SeekFrom::Start(pos))?;
    Ok(())
}

pub(crate) fn show(
    mut streams: Vec<Stream<'_>>,
    manifest: Option<&Path>,
    follow: bool,
    mut tail: Option<usize>,
    json: bool,
) -> Result<String, CliError> {
    let mut output = io::stdout().lock();
    loop {
        let mut projects = BTreeMap::new();
        let mut active = Vec::new();
        let running = match manifest {
            Some(path) if follow => processes::is_running(path).map_err(CliError::input)?,
            _ => false,
        };
        for mut stream in streams {
            let live = match stream.instance {
                None => running,
                Some(_) if !follow => false,
                Some((_, Origin::Standalone(path))) => match standalone(path) {
                    Ok(instance) => instance.status == "running",
                    Err(err) if err.kind() == io::ErrorKind::NotFound => false,
                    Err(err) => return Err(CliError::input(err.to_string())),
                },
                Some((item, Origin::Project(dir))) => {
                    // Read each snapshot once per pass. Do not follow a replacement
                    // under the old ID, even if a different service is still live.
                    let states = projects
                        .entry(dir)
                        .or_insert_with(|| processes::read_states(dir));
                    let current = states.as_ref().map_err(CliError::input)?.get(&item.name);
                    if current.is_some_and(|row| row.id != item.id) {
                        continue;
                    }
                    current.is_some_and(|row| {
                        matches!(row.status.as_str(), "pending" | "starting" | "running")
                    })
                }
            };
            if let Err(err) = stream.read(tail, live, json, &mut output) {
                if err.kind() == io::ErrorKind::BrokenPipe {
                    return Ok(String::new());
                }
                return Err(CliError::input(format!("{}: {err}", stream.file.display())));
            }
            if live {
                active.push(stream);
            }
        }
        output
            .flush()
            .map_err(|err| CliError::input(err.to_string()))?;
        if active.is_empty() {
            return Ok(String::new());
        }
        // A pending service can create its file after the first poll. All
        // bytes in that new file are live output, even with --tail 0.
        tail = None;
        streams = active;
        thread::sleep(Duration::from_millis(120));
    }
}
