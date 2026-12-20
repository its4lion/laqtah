//! Embeds `docs/releases/<X.Y.Z>.md` as the stable release notes available to the app.

use std::{env, fs, path::PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let releases_dir = manifest_dir.join("../../docs/releases");
    println!("cargo:rerun-if-changed={}", releases_dir.display());

    let mut releases: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&releases_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
            let Some(version) = name.strip_suffix(".md") else { continue };
            let valid = version.split('.').count() == 3
                && version
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
            if !valid {
                continue;
            }
            println!("cargo:rerun-if-changed={}", path.display());
            releases.push((version.to_owned(), path));
        }
    }
    releases.sort_by(|left, right| left.0.cmp(&right.0));

    let mut generated = String::from("pub const RELEASE_NOTES: &[(&str, &str)] = &[\n");
    for (version, path) in releases {
        let version = format!("{version:?}");
        let path = format!("{:?}", path.to_string_lossy());
        generated.push_str(&format!("    ({version}, include_str!({path})),\n"));
    }
    generated.push_str("];\n");

    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("release_notes.rs");
    fs::write(out, generated).expect("write bundled release notes");
}
