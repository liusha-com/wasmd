//! Generate the small component type sections shipped in the guest crates.
//! Keep the WIT toolchain out of application dependencies and build scripts.
use std::{error::Error, fs, path::Path};
use wit_component::{StringEncoding, metadata};
use wit_parser::Resolve;

fn main() -> Result<(), Box<dyn Error>> {
    let check = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [arg] if arg == "--check" => true,
        _ => return Err("usage: wasmd-meta [--check]".into()),
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut resolve = Resolve::default();
    let (pkg, _) = resolve.push_path(root.join("guest.wit"))?;
    for (name, package) in [
        ("network", "wasmd-net"),
        ("requests", "wasmd-http"),
        ("serial-handler", "wasmd-http"),
        ("async-handler", "wasmd-http"),
    ] {
        let world = resolve.select_world(&[pkg], Some(name))?;
        let bytes = metadata::encode(&resolve, world, StringEncoding::UTF8, None)?;
        let path = root
            .join("..")
            .join(package)
            .join("src")
            .join(format!("{name}.wit.bin"));
        if check {
            if fs::read(&path)? != bytes {
                return Err(format!("stale component metadata in {}", path.display()).into());
            }
        } else {
            fs::write(path, bytes)?;
        }
    }
    Ok(())
}
