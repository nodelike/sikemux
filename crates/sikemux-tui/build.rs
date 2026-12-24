use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::PathBuf;

use flate2::read::GzDecoder;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    let faces_dir = manifest_dir.join("../../app/assets/faces");
    let icons_dir = manifest_dir.join("../../app/assets/icons");

    println!("cargo:rerun-if-changed={}", faces_dir.display());
    for icon in [
        "claude.svg",
        "antigravity.svg",
        "codex.svg",
        "opencode.svg",
        "grok.svg",
        "hermes.svg",
        "empryo.svg",
        "muse.svg",
        "omp.svg",
        "pi.svg",
        "logo.svg",
        "agent.svg",
    ] {
        println!("cargo:rerun-if-changed={}", icons_dir.join(icon).display());
    }

    if let Err(err) = pack_faces(&faces_dir, &out_dir.join("faces.bin.zst")) {
        eprintln!("pack faces.bin.zst failed: {err}");
        std::process::exit(1);
    }
}

fn pack_faces(dir: &PathBuf, out_path: &PathBuf) -> io::Result<()> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".json.gz"))
        {
            println!("cargo:rerun-if-changed={}", path.display());
            files.push((name.to_owned(), path));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let out_file = File::create(out_path)?;
    let mut encoder = zstd::stream::write::Encoder::new(BufWriter::new(out_file), 19)?;
    let mut json = Vec::new();
    for (name, path) in files {
        json.clear();
        let file = File::open(&path)?;
        GzDecoder::new(file).read_to_end(&mut json)?;
        let name_bytes = name.as_bytes();
        let name_len = u32::try_from(name_bytes.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "face name too long"))?;
        let json_len = u32::try_from(json.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "face json too large"))?;
        encoder.write_all(&name_len.to_le_bytes())?;
        encoder.write_all(name_bytes)?;
        encoder.write_all(&json_len.to_le_bytes())?;
        encoder.write_all(&json)?;
    }
    let mut writer = encoder.finish()?;
    writer.flush()
}
