//! A detached supervisor keeps ownership of the project and all unchanged children.
//! The invoking CLI resolves the new plan before requesting any interruption.
use super::{
    CONTROL_TIMEOUT, COOKIE_BYTES, Endpoint, Outcome, Plan, Request, ServiceGroup, ServiceSpec,
    Services, TICK, accept_control, control, cookie, startup_guard, try_lock,
};
use crate::deployment::network;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read as _, Write as _},
    net::{Shutdown, TcpListener, TcpStream},
    path::Path,
    thread,
    time::Duration,
};

#[derive(Serialize, Deserialize)]
pub(super) struct Credentials {
    request: String,
    proof: String,
}

impl Credentials {
    pub(super) fn new() -> Result<Self, String> {
        Ok(Self {
            request: cookie()?,
            proof: cookie()?,
        })
    }

    pub(super) fn matches(&self, received: &[u8]) -> bool {
        received == self.request.as_bytes()
    }
}

pub(super) fn send(manifest: &Path, dir: &Path) -> Result<Option<Outcome>, String> {
    let _startup = startup_guard(dir)?;
    if try_lock(dir)?.is_some() {
        return Ok(None);
    }
    let file = fs::File::open(dir.join("control.json"))
        .map_err(|err| format!("deployment is starting or stopping: {err}"))?;
    let endpoint: Endpoint = serde_json::from_reader(file).map_err(|err| err.to_string())?;
    let auth = endpoint.reapply.as_ref().ok_or_else(|| {
        "deployment is already running in the foreground or with an older supervisor. Use 'wasmd compose down' first".to_owned()
    })?;
    let plan = Plan::load(manifest, None).map_err(|err| err.message)?;
    let data = serde_json::to_vec(&plan).map_err(|err| err.to_string())?;
    let invoke = || -> io::Result<Result<Outcome, String>> {
        let mut stream = endpoint.connect_with(&auth.request)?;
        // A stale control file can refer to a reused port. Require the supervisor
        // to prove its identity before sending any guest environment values.
        let mut proof = [0; COOKIE_BYTES * 2];
        stream.read_exact(&mut proof)?;
        if proof != auth.proof.as_bytes() {
            return Err(io::Error::other("unexpected deployment supervisor"));
        }
        stream.write_all(&data)?;
        stream.shutdown(Shutdown::Write)?;
        // Each guest has its own startup deadline, including during recovery.
        stream.set_read_timeout(None)?;
        Ok(serde_json::from_reader(io::BufReader::new(stream))?)
    };
    invoke()
        .map_err(|err| format!("cannot update deployment: {err}"))?
        .map(Some)
}

pub(super) fn serve(
    mut stream: TcpStream,
    listener: &TcpListener,
    endpoint: &Endpoint,
    group: &mut ServiceGroup,
) {
    let Some(auth) = &endpoint.reapply else {
        return;
    };
    let receive = || -> io::Result<Plan> {
        stream.set_read_timeout(Some(CONTROL_TIMEOUT))?;
        stream.set_write_timeout(Some(CONTROL_TIMEOUT))?;
        (&stream).write_all(auth.proof.as_bytes())?;
        Ok(serde_json::from_reader(io::BufReader::new(&stream))?)
    };
    let result = receive()
        .map_err(|err| format!("cannot read deployment update: {err}"))
        .and_then(|plan| {
            plan.commands(&group.manifest, &group.generation)
                .map_err(|err| err.message)
        })
        .and_then(|specs| group.apply(specs, listener, endpoint));
    let _ = serde_json::to_writer(&mut stream, &result);
}

impl ServiceGroup {
    fn unchanged(&self, spec: &ServiceSpec) -> bool {
        let name = &spec.instance.name;
        self.specs.get(name).is_some_and(|prior| {
            prior.config_hash == spec.config_hash
                && (prior.routes_hash == spec.routes_hash || self.states[name].status == "exited")
        })
    }

    fn apply(
        &mut self,
        mut specs: Services,
        listener: &TcpListener,
        endpoint: &Endpoint,
    ) -> Result<Outcome, String> {
        let mut changed: BTreeSet<_> = self.states.keys().cloned().collect();
        specs.retain(|spec| {
            let name = &spec.instance.name;
            if self.unchanged(spec) {
                changed.remove(name);
                false
            } else {
                changed.insert(name.clone());
                true
            }
        });
        if changed.is_empty() {
            return Ok(Outcome::Unchanged);
        }

        let previous = self.states.clone();
        let old = self.withdraw(&changed);
        self.prepared(specs);
        if let Err(err) = self.await_ready(listener, endpoint) {
            self.withdraw(&changed);
            // Restore only previously live services. Completed jobs may have
            // external side effects, and manually stopped jobs must stay stopped.
            self.states = previous;
            let mut restart = Vec::new();
            for mut spec in old {
                let name = &spec.instance.name;
                if self.states[name].status == "running" {
                    // Operators may have stopped or removed a dependency since launch.
                    spec.depends_on.retain(|peer| {
                        self.states
                            .get(peer)
                            .is_some_and(|s| matches!(s.status.as_str(), "running" | "exited"))
                    });
                    restart.push(spec);
                } else {
                    self.specs.insert(name.clone(), spec);
                }
            }
            self.prepared(restart);
            if let Err(recovery) = self.await_ready(listener, endpoint) {
                let failed: BTreeSet<_> = changed
                    .into_iter()
                    .filter(|name| {
                        self.states.get(name).is_some_and(|instance| {
                            matches!(instance.status.as_str(), "pending" | "starting" | "failed")
                        })
                    })
                    .collect();
                self.withdraw(&failed);
                self.save()?;
                return Err(format!(
                    "{err}; failed to restore previous services: {recovery}"
                ));
            }
            return Err(format!("{err}; previous configuration restored"));
        }
        Ok(Outcome::Updated)
    }

    fn withdraw(&mut self, names: &BTreeSet<String>) -> Services {
        for service in self
            .active
            .iter_mut()
            .rev()
            .filter(|s| names.contains(&s.name))
        {
            let _ = service.stop(Duration::from_secs(10));
            service.terminate();
            network::unregister(&self.dir, &service.name);
        }
        self.active.retain(|s| !names.contains(&s.name));
        self.pending.retain(|name| !names.contains(name));
        self.states.retain(|name, _| !names.contains(name));
        self.dirty = true;
        names
            .iter()
            .filter_map(|name| self.specs.remove(name))
            .collect()
    }

    // The caller owns startup.lock through the reply. Continue handling child
    // ready notifications while the new dependency graph starts.
    fn await_ready(&mut self, listener: &TcpListener, endpoint: &Endpoint) -> Result<(), String> {
        loop {
            self.progress(endpoint.port)?;
            if self.ready() {
                return Ok(());
            }
            thread::sleep(TICK);
            match accept_control(listener, endpoint, self)? {
                Some(Request::Stop(_)) => return Err("deployment update interrupted".into()),
                Some(Request::Manage(mut stream, _)) => {
                    control::reply(&mut stream, &Err("deployment update in progress".into()));
                }
                Some(Request::Reapply(_)) | None => {}
            }
        }
    }
}
