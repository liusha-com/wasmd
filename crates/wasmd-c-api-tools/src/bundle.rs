use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    io::Read,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn hash(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut bytes = vec![0u8; 65536];
    loop {
        let n = file.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        digest.update(&bytes[..n]);
    }
    Ok(format!("{:x}", digest.finalize()))
}
fn filename(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}
pub fn run(mode: &str, args: &[String]) -> Result<()> {
    if mode == "verify-bundle" {
        if args.len() != 1 {
            return Err("verify-bundle OUTPUT".into());
        }
        verify(Path::new(&args[0]))?;
    } else {
        if args.len() != 3 || !["interpreter", "cranelift"].contains(&args[2].as_str()) {
            return Err("bundle LIBRARY_DIRECTORY NEW_OUTPUT_DIRECTORY interpreter|cranelift (native-host builds only)".into());
        }
        create(Path::new(&args[0]), Path::new(&args[1]), &args[2])?;
    }
    println!("SDK candidate integrity check passed (unsigned, not a release attestation)");
    Ok(())
}
fn create(lib: &Path, out: &Path, features: &str) -> Result<()> {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../wasmd-c-api");
    let mut files = vec![
        (base.join("include/wasmd.h"), "wasmd.h"),
        (base.join("abi/v1.1.txt"), "ABI.txt"),
        (base.join("../../LICENSE"), "LICENSE"),
        (base.join("abi/SDK.md"), "README.md"),
        (base.join("examples/hello.c"), "hello.c"),
        (base.join("examples/embedding.c"), "embedding.c"),
    ];
    let names: &[&str] = match std::env::consts::OS {
        "windows" => &[
            "wasmd_c_api.dll",
            "wasmd_c_api.dll.lib",
            "wasmd_c_api.lib",
            "windows.0.52.0.lib",
        ],
        "linux" => &["libwasmd_c_api.so", "libwasmd_c_api.a"],
        "macos" => &["libwasmd_c_api.dylib", "libwasmd_c_api.a"],
        _ => return Err("unsupported native SDK platform".into()),
    };
    for name in names {
        files.push((lib.join(name), name));
    }
    if files.iter().any(|(p, _)| !p.is_file()) {
        return Err("missing SDK input artifact".into());
    }
    // Refuse existing destination; incomplete candidates are deliberately left for diagnosis.
    fs::create_dir(out)?;
    for (source, name) in files {
        fs::copy(source, out.join(name))?;
    }
    let compiler = std::process::Command::new("rustc").arg("-Vv").output()?;
    if !compiler.status.success() {
        return Err("rustc identity unavailable".into());
    }
    fs::write(
        out.join("BUILD.txt"),
        format!(
            "ABI=1.1\nOS={}\nARCH={}\nFEATURES={features}\nPROFILE=caller-selected; see native gate\n{}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            String::from_utf8(compiler.stdout)?
        ),
    )?;
    let mut names = fs::read_dir(out)?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<Vec<_>>>()?;
    names.sort();
    let mut manifest = String::new();
    for name in names {
        writeln!(manifest, "{}  {name}", hash(&out.join(&name))?)?;
    }
    fs::write(out.join("MANIFEST.sha256"), manifest)?;
    verify(out)
}
fn verify(out: &Path) -> Result<()> {
    let manifest = fs::read_to_string(out.join("MANIFEST.sha256"))?;
    let mut names = BTreeSet::new();
    for line in manifest.lines() {
        let (digest, name) = line.split_once("  ").ok_or("malformed manifest")?;
        if !filename(name) || !names.insert(name.to_owned()) || name == "MANIFEST.sha256" {
            return Err("unsafe or duplicate manifest name".into());
        }
        if !fs::symlink_metadata(out.join(name))?.file_type().is_file()
            || hash(&out.join(name))? != digest
        {
            return Err("SDK hash mismatch or non-regular file".into());
        }
    }
    for name in [
        "wasmd.h",
        "ABI.txt",
        "BUILD.txt",
        "LICENSE",
        "README.md",
        "hello.c",
        "embedding.c",
    ] {
        if !names.contains(name) {
            return Err("incomplete manifest".into());
        }
    }
    if ![
        &[
            "wasmd_c_api.dll",
            "wasmd_c_api.dll.lib",
            "wasmd_c_api.lib",
            "windows.0.52.0.lib",
        ][..],
        &["libwasmd_c_api.so", "libwasmd_c_api.a"][..],
        &["libwasmd_c_api.dylib", "libwasmd_c_api.a"][..],
    ]
    .iter()
    .any(|set| set.iter().all(|name| names.contains(*name)))
    {
        return Err("missing SDK libraries".into());
    }
    names.insert("MANIFEST.sha256".into());
    let actual = fs::read_dir(out)?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<BTreeSet<_>>>()?;
    if actual != names {
        return Err("unlisted SDK files".into());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_cannot_escape_sdk_directory() {
        for name in ["../x", "/x", "C:x", "a\\b", "a/b", "", ".", ".."] {
            assert!(!filename(name));
        }
        assert!(filename("wasmd_c_api.dll.lib"));
    }
    #[test]
    fn corrupt_or_incomplete_candidate_fails_closed() {
        let dir = std::env::temp_dir().join(format!(
            "wasmd-sdk-negative-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("wasmd.h"), "corrupt").unwrap();
        fs::write(dir.join("MANIFEST.sha256"), "0000  wasmd.h\n").unwrap();
        assert!(verify(&dir).is_err());
        fs::write(
            dir.join("MANIFEST.sha256"),
            format!("{}  wasmd.h\n", hash(&dir.join("wasmd.h")).unwrap()),
        )
        .unwrap();
        assert!(verify(&dir).is_err());
        // Only remove the two known files created by this test, never recurse.
        fs::remove_file(dir.join("wasmd.h")).unwrap();
        fs::remove_file(dir.join("MANIFEST.sha256")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
