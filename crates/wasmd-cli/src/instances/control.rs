//! Instance control is authenticated separately from whole-project shutdown.
//! Never signal a PID read from a state file: the OS can reuse it.
use super::{Action, Shutdown};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read as _, Write as _},
    net::{Ipv4Addr, Shutdown as SocketShutdown, SocketAddr, TcpListener, TcpStream},
    path::Path,
    thread,
    time::Duration,
};

#[derive(Serialize, Deserialize)]
pub(crate) struct Control {
    port: u16,
    token: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    pub(crate) id: String,
    pub(crate) action: Action,
}

impl Control {
    pub(crate) fn new(port: u16) -> io::Result<Self> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Self {
            port,
            token: hex::encode(bytes),
        })
    }

    pub(crate) fn matches(&self, token: &[u8; 64]) -> bool {
        self.token.as_bytes() == token
    }

    pub(crate) fn standalone(id: String, shutdown: Shutdown) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let control = Self::new(listener.local_addr()?.port())?;
        let token = control.token.clone();
        thread::Builder::new()
            .name("wasmd-instance-control".into())
            .spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    if stream
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .is_err()
                    {
                        continue;
                    }
                    let mut received = [0; 64];
                    if stream.read_exact(&mut received).is_err() || received != token.as_bytes() {
                        continue;
                    }
                    let Ok(request) = read(&stream) else { continue };
                    if request.id != id || request.action == Action::Remove {
                        reply(&mut stream, &Err("invalid stop request".into()));
                        continue;
                    }
                    reply(&mut stream, &Ok(()));
                    drop(stream);
                    if let (Some(shutdown), Action::Stop(seconds)) = (&shutdown, request.action) {
                        shutdown();
                        thread::sleep(Duration::from_secs(u64::from(seconds)));
                    }
                    std::process::exit(0);
                }
            })?;
        Ok(control)
    }
}

pub(crate) fn read(stream: &TcpStream) -> io::Result<Request> {
    Ok(serde_json::from_reader(stream.take(512))?)
}

pub(crate) fn reply(stream: &mut TcpStream, result: &Result<(), String>) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    if let Ok(data) = serde_json::to_vec(result) {
        let _ = stream.write_all(&data);
    }
}

pub(crate) fn send(path: &Path, id: &str, action: Action) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Record {
        control: Option<Control>,
    }
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let record: Record = serde_json::from_reader(file).map_err(|e| e.to_string())?;
    let endpoint = record.control.ok_or_else(||
        "instance started by an older Wasmd version; restart it with this version to enable individual control".to_owned())?;
    let invoke = || -> io::Result<Result<(), String>> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, endpoint.port));
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(1))?;
        stream.set_write_timeout(Some(Duration::from_secs(1)))?;
        stream.set_read_timeout(Some(action.wait_limit()))?;
        let mut data = endpoint.token.into_bytes();
        serde_json::to_writer(
            &mut data,
            &Request {
                id: id.to_owned(),
                action,
            },
        )?;
        stream.write_all(&data)?;
        stream.shutdown(SocketShutdown::Write)?;
        Ok(serde_json::from_reader(stream.take(4096))?)
    };
    invoke().map_err(|e| format!("cannot contact instance {id}: {e}"))?
}
