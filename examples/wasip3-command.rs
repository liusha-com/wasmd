//! Pass a greeting, set WASMD_TEST and preopen a writable /data directory.
use std::{env, fs, io, path::Path};

fn main() -> io::Result<()> {
    let greeting = env::args().nth(1).unwrap_or_else(|| "hello".into());
    let name = env::var("WASMD_TEST").unwrap_or_else(|_| "world".into());
    let directory = Path::new("/data");
    let file = directory.join("result.txt");
    fs::write(&file, format!("{greeting} {name}"))?;
    let metadata = file.metadata()?;
    assert!(metadata.is_file());
    metadata.modified()?;
    assert!(fs::read_dir(directory)?.any(|entry| entry.is_ok_and(|e| e.path() == file)));
    println!("{}", fs::read_to_string(&file)?);
    Ok(())
}
