//! Each standalone CLI process runs one guest. Its HTTP workers and WASI
//! contexts share a single append stream for the lifetime of its ps record.
use std::{fmt, fs::File, io::Write as _, path::Path, sync::Mutex};

static LOG: Mutex<Option<File>> = Mutex::new(None);

pub(crate) struct Lease {
    _record: File,
}

impl Lease {
    pub(super) fn new(record: File, path: &Path) -> Self {
        let mut options = File::options();
        options.create_new(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(path) {
            Ok(file) => {
                *LOG.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(file);
            }
            Err(e) => eprintln!("wasmd: cannot create instance log: {e}"),
        }
        Self { _record: record }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Close the log before releasing the shared lock on the instance.
        *LOG.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

pub(crate) fn record(bytes: &[u8]) {
    let mut log = LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(file) = &mut *log
        && let Err(e) = file.write_all(bytes)
    {
        // A full log volume must not fail guest writes or flood stderr.
        *log = None;
        eprintln!("wasmd: cannot write instance log: {e}");
    }
}

pub(crate) fn event(message: fmt::Arguments<'_>) {
    let line = format!("{message}\n");
    record(line.as_bytes());
    eprint!("{line}");
}
