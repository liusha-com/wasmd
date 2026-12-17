//! One private, single-service deployment per execution attempt. The manifest
//! is generated from a restricted schema, never supplied by the API client.
use super::{Error, ResultApi, Runtime, valid_id};
use crate::{
    deployment::{manifest, network, processes, source},
    instances::{Action, Instance},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_LOG: u64 = 65_536;
const MAX_MODULE: u64 = 256 * 1024 * 1024;
const MISSING: Error = Error(404, "not_found", "no such workload");
const INVALID: Error = Error(400, "invalid_spec", "invalid workload configuration");
const UNAVAILABLE: Error = Error(500, "state_error", "cannot read workload state");

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Spec {
    source: String,
    sha256: Option<String>,
    labels: BTreeMap<String, String>,
    environment: BTreeMap<String, String>,
    args: Vec<String>,
    ports: Vec<String>,
    allow_http: Vec<String>,
    allow_tcp: Vec<String>,
    allow_tls: Vec<String>,
    allow_dns: Vec<String>,
    cpus: Option<String>,
    mem_limit: Option<String>,
    lifecycle: Option<String>,
    // Serialization is used solely to hash the immutable spec. Keep the
    // old null slots so retries for unchanged workloads still match on upgrade.
    #[serde(skip_deserializing, rename = "workers")]
    legacy_workers: (),
    #[serde(skip_deserializing, rename = "queue_capacity")]
    legacy_queue: (),
    #[serde(skip_deserializing, rename = "fuel")]
    legacy_fuel: (),
    timeout_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    spec_hash: String,
    source: String,
    sha256: String,
    labels: BTreeMap<String, String>,
    created_at_ms: u64,
}

impl Spec {
    fn parse(body: &[u8]) -> Result<Self, Error> {
        // Serde also supports positional struct sequences. The wire contract
        // only accepts named fields, including when defaults are available.
        if body.trim_ascii_start().first() != Some(&b'{') {
            return Err(INVALID);
        }
        let mut spec: Self = serde_json::from_slice(body).map_err(|_| INVALID)?;
        if let Some(digest) = &mut spec.sha256 {
            *digest = source::normalize_digest(digest).map_err(|_| INVALID)?;
        }
        if Path::new(&spec.source)
            .extension()
            .is_none_or(|ext| ext != "wasm")
            || spec.source.split('/').any(|s| {
                s.is_empty()
                    || matches!(s, "." | "..")
                    || s.ends_with('.')
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
            || spec
                .args
                .iter()
                .chain(spec.environment.values())
                .any(|v| v.contains('\0'))
            || spec.timeout_ms == Some(0)
        {
            return Err(INVALID);
        }
        Ok(spec)
    }

    fn digest(&self) -> ResultApi<String> {
        Ok(hex::encode(Sha256::digest(
            serde_json::to_vec(self).map_err(|_| INVALID)?,
        )))
    }

    fn manifest(&self, id: &str) -> String {
        let mut service = json!({
            "source":"module.wasm", "on_failure":"isolate",
            "environment":self.environment, "args":self.args, "ports":self.ports,
            "allow_http":self.allow_http, "allow_tcp":self.allow_tcp,
            "allow_tls":self.allow_tls, "allow_dns":self.allow_dns,
            "cpus":self.cpus, "mem_limit":self.mem_limit, "lifecycle":self.lifecycle,
        });
        if let Some(timeout) = self.timeout_ms {
            service["timeout_ms"] = Value::String(timeout.to_string());
        }
        // JSON is valid YAML. Escape every dollar before Compose interpolation
        // so a guest cannot read the daemon's environment through its spec.
        json!({"name":format!("node-{id}"), "services":{(id):service}})
            .to_string()
            .replace('$', "$$")
    }

    fn snapshot(&self, modules: &Path, dir: &Path) -> ResultApi<String> {
        let missing = Error(
            404,
            "module_not_found",
            "module not found in module directory",
        );
        let path = modules
            .join(&self.source)
            .canonicalize()
            .map_err(|_| missing)?;
        if !path.starts_with(modules) || !path.is_file() {
            return Err(INVALID);
        }
        let input = File::open(path)?;
        let mut output = File::create_new(dir.join("module.wasm"))?;
        let digest = source::copy_wasm(input, &mut output, MAX_MODULE).map_err(|_| {
            Error(
                422,
                "invalid_module",
                "expected a Wasm binary up to 256 MiB",
            )
        })?;
        if self.sha256.as_ref().is_some_and(|pin| *pin != digest) {
            return Err(Error(422, "digest_mismatch", "module SHA-256 mismatch"));
        }
        Ok(digest)
    }
}

#[test]
fn process_limits_keep_the_same_workload_identity_across_upgrades() {
    let Ok(spec) = Spec::parse(br#"{"source":"backend.wasm","cpus":"1.5","mem_limit":"512m"}"#)
    else {
        panic!("valid process limits must be accepted");
    };
    // Digest of the same workload before the retired options were removed.
    assert_eq!(
        spec.digest().ok().as_deref(),
        Some("715e3ff2b5f062e539ecb057af4fdc2441aa0f17fa591139bb3439fc59c66660")
    );
    let manifest: Value = serde_json::from_str(&spec.manifest("web")).unwrap();
    let service = &manifest["services"]["web"];
    assert_eq!(service["cpus"], "1.5");
    assert_eq!(service["mem_limit"], "512m");
    assert!(service.get("timeout_ms").is_none());
}

pub(super) struct Workload<'a> {
    id: &'a str,
    dir: PathBuf,
    lock: &'a Mutex<()>,
}

impl Runtime {
    pub(super) fn workload<'a>(&'a self, id: &'a str) -> Workload<'a> {
        let index = usize::from(Sha256::digest(id)[0]) % self.locks.len();
        Workload {
            id,
            // The prefix avoids reserved Windows device names.
            dir: self.root.join(format!("w-{id}")),
            lock: &self.locks[index],
        }
    }

    pub(super) fn list(&self) -> ResultApi<Value> {
        let mut workloads = BTreeMap::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_prefix("w-"))
                .filter(|id| valid_id(id))
            else {
                continue;
            };
            if entry.file_type()?.is_dir() {
                let workload = self.workload(id);
                let _guard = workload.lock()?;
                if workload.dir.try_exists()? {
                    workloads.insert(id.to_owned(), workload.status()?);
                }
            }
        }
        Ok(json!({"workloads":workloads.into_values().collect::<Vec<_>>()}))
    }
}

impl Workload<'_> {
    pub(super) fn lock(&self) -> ResultApi<MutexGuard<'_, ()>> {
        self.lock.lock().map_err(|_| UNAVAILABLE)
    }

    fn manifest(&self) -> PathBuf {
        self.dir.join("wasmd.yaml")
    }

    fn project(&self) -> ResultApi<PathBuf> {
        processes::project_dir(&self.manifest()).map_err(|_| UNAVAILABLE)
    }

    fn record(&self) -> ResultApi<Record> {
        if !self.dir.try_exists()? {
            return Err(MISSING);
        }
        // Never treat an unrelated directory or a link to a user-managed
        // manifest as a private deployment, even when deleting by ID.
        if !self.dir.symlink_metadata()?.is_dir()
            || !self
                .manifest()
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            return Err(UNAVAILABLE);
        }
        let file = File::open(self.dir.join("record.json")).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                MISSING
            } else {
                e.into()
            }
        })?;
        serde_json::from_reader(file).map_err(|_| UNAVAILABLE)
    }

    pub(super) fn create(&self, modules: &Path, body: &[u8]) -> ResultApi<(u16, Value)> {
        let spec = Spec::parse(body)?;
        let spec_hash = spec.digest()?;
        if self.dir.try_exists()? {
            if self.record()?.spec_hash != spec_hash {
                return Err(Error(
                    409,
                    "conflict",
                    "workload ID already has a different spec",
                ));
            }
            return Ok((200, self.status()?));
        }

        // Publish the complete record and snapshot together. A retry never
        // rereads a source path that may have been replaced or removed.
        let staging = tempfile::tempdir_in(self.dir.parent().expect("workload parent"))?;
        let manifest = staging.path().join("wasmd.yaml");
        fs::write(&manifest, spec.manifest(self.id))?;
        manifest::config(&manifest, true, true).map_err(|_| INVALID)?;
        let record = Record {
            spec_hash,
            sha256: spec.snapshot(modules, staging.path())?,
            source: spec.source,
            labels: spec.labels,
            created_at_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| UNAVAILABLE)?
                .as_millis()
                .try_into()
                .map_err(|_| UNAVAILABLE)?,
        };
        serde_json::to_writer(
            File::create_new(staging.path().join("record.json"))?,
            &record,
        )
        .map_err(|_| UNAVAILABLE)?;
        fs::rename(staging.path(), &self.dir)?;
        Ok((201, self.status()?))
    }

    fn instance(&self) -> ResultApi<Option<Instance>> {
        processes::instances(&self.project()?)
            .map_err(|_| UNAVAILABLE)
            .map(|mut instances| instances.remove(self.id))
    }

    pub(super) fn status(&self) -> ResultApi<Value> {
        let record = self.record()?;
        let item = self.instance()?;
        let mut reason = None;
        let status = if let Some(instance) = &item {
            reason = instance.reason.as_deref();
            instance.status.as_str()
        } else if self.dir.join("started").try_exists()? {
            if processes::is_running(&self.manifest()).map_err(|_| UNAVAILABLE)? {
                "starting"
            } else {
                reason = Some("execution status unavailable after start");
                "failed"
            }
        } else {
            "created"
        };
        let endpoint = if status == "running" {
            network::workload_endpoint(&self.project()?, self.id).map_err(|_| UNAVAILABLE)?
        } else {
            None
        };
        let instance = item.as_ref();
        Ok(json!({
            "id":self.id, "status":status, "created_at_ms":record.created_at_ms,
            "source":record.source, "sha256":record.sha256, "labels":record.labels,
            "instance_id":instance.map(|i|&i.id), "pid":instance.and_then(|i|i.pid),
            "ports":instance.and_then(|i|i.ports.as_deref()), "endpoint":endpoint,
            "exit_code":if status == "exited" { Some(0) } else { instance.and_then(|i|i.exit_code) },
            "reason":reason,
        }))
    }

    // Older daemons always wrote these keys, even for the default settings.
    // Only migrate this daemon's generated JSON, never a user's Compose file.
    fn upgrade_manifest(&self) -> ResultApi<()> {
        let path = self.manifest();
        let mut doc: Value =
            serde_json::from_reader(File::open(&path)?).map_err(|_| UNAVAILABLE)?;
        let service = doc
            .get_mut("services")
            .and_then(|services| services.get_mut(self.id))
            .and_then(Value::as_object_mut)
            .ok_or(UNAVAILABLE)?;
        let fields = service.len();
        service.retain(|key, _| !matches!(key.as_str(), "workers" | "queue_capacity" | "fuel"));
        if service.len() != fields {
            let mut temp = tempfile::NamedTempFile::new_in(&self.dir)?;
            serde_json::to_writer(temp.as_file_mut(), &doc).map_err(|_| UNAVAILABLE)?;
            temp.persist(path).map_err(|e| e.error)?;
        }
        Ok(())
    }

    pub(super) fn start(&self) -> ResultApi<Value> {
        self.record()?;
        let started = self.dir.join("started");
        if !started.try_exists()? {
            self.upgrade_manifest()?;
        }
        // Claim the attempt before spawning. A lost response, a supervisor
        // crash or a daemon restart must never replay a completed command.
        match File::create_new(started) {
            Ok(file) => file.sync_all()?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return self.status(),
            Err(e) => return Err(e.into()),
        }
        processes::start_workload(&self.manifest()).map_err(|_| {
            Error(
                422,
                "start_failed",
                "workload failed to start, see status and logs",
            )
        })?;
        self.status()
    }

    pub(super) fn stop(&self) -> ResultApi<Value> {
        self.record()?;
        if let Some(instance) = self.instance()?
            && matches!(instance.status.as_str(), "running" | "pending" | "starting")
        {
            processes::manage(&self.project()?, &instance.id, Action::Stop(5))
                .map_err(|_| Error(503, "stop_failed", "could not stop workload, retry"))?;
        }
        self.status()
    }

    pub(super) fn remove(&self) -> ResultApi<Value> {
        if self.dir.try_exists()? {
            self.record()?;
            let project = self.project()?;
            // The HTTP runtime provisions /data automatically. Use the
            // supervisor's ownership and lease checks for that volume.
            let (_, cleanup) = processes::down(&self.manifest(), true)
                .map_err(|_| Error(503, "delete_failed", "could not clean up workload, retry"))?;
            if !cleanup.in_use.is_empty() {
                return Err(Error(
                    409,
                    "volume_in_use",
                    "workload data still in use, retry deletion",
                ));
            }
            if project.try_exists()? {
                fs::remove_dir_all(project)?;
            }
            fs::remove_dir_all(&self.dir)?;
        }
        Ok(json!({"id":self.id,"deleted":true}))
    }

    pub(super) fn logs(&self) -> ResultApi<Value> {
        self.record()?;
        let path = processes::service_log(&self.project()?, self.id);
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(json!({"logs":"","truncated":false}));
            }
            Err(e) => return Err(e.into()),
        };
        let offset = file.metadata()?.len().saturating_sub(MAX_LOG);
        file.seek(SeekFrom::Start(offset))?;
        let mut buf = Vec::new();
        file.take(MAX_LOG).read_to_end(&mut buf)?;
        Ok(json!({"logs":String::from_utf8_lossy(&buf),"truncated":offset != 0}))
    }
}
