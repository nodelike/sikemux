use std::path::{Path, PathBuf};
use std::process::Command;

fn embed_windows_resources(bin: &str, description: &str, ico_rel: &str) -> Result<(), String> {
    println!("cargo:rerun-if-changed={ico_rel}");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR")
            .ok_or_else(|| "CARGO_MANIFEST_DIR is unset".to_owned())?,
    );
    let out_dir =
        PathBuf::from(std::env::var_os("OUT_DIR").ok_or_else(|| "OUT_DIR is unset".to_owned())?);
    let ico_src = manifest_dir.join(ico_rel);
    if !ico_src.is_file() {
        return Err(format!("Windows icon is missing at {}", ico_src.display()));
    }
    std::fs::copy(&ico_src, out_dir.join("sikemux.ico"))
        .map_err(|error| format!("copy {}: {error}", ico_src.display()))?;

    let version = std::env::var("CARGO_PKG_VERSION")
        .map_err(|error| format!("CARGO_PKG_VERSION: {error}"))?;
    let numeric = numeric_version(&version);
    let rc_path = out_dir.join(format!("{bin}.rc"));
    let res_path = out_dir.join(format!("{bin}.res"));
    let rc_body = format!(
        "1 ICON \"sikemux.ico\"\r\n\
         1 VERSIONINFO\r\n\
         FILEVERSION {numeric}\r\n\
         PRODUCTVERSION {numeric}\r\n\
         FILEOS 0x40004\r\n\
         FILETYPE 0x1\r\n\
         BEGIN\r\n\
           BLOCK \"StringFileInfo\"\r\n\
           BEGIN\r\n\
             BLOCK \"040904B0\"\r\n\
             BEGIN\r\n\
               VALUE \"CompanyName\", \"Sikemux\"\r\n\
               VALUE \"FileDescription\", \"{description}\"\r\n\
               VALUE \"FileVersion\", \"{version}\"\r\n\
               VALUE \"LegalCopyright\", \"Copyright (c) Sikemux contributors\"\r\n\
               VALUE \"OriginalFilename\", \"{bin}.exe\"\r\n\
               VALUE \"ProductName\", \"Sikemux\"\r\n\
               VALUE \"ProductVersion\", \"{version}\"\r\n\
             END\r\n\
           END\r\n\
           BLOCK \"VarFileInfo\"\r\n\
           BEGIN\r\n\
             VALUE \"Translation\", 0x409, 1200\r\n\
           END\r\n\
         END\r\n"
    );
    std::fs::write(&rc_path, rc_body)
        .map_err(|error| format!("write {}: {error}", rc_path.display()))?;

    let rc_exe = find_rc_exe();
    #[allow(clippy::disallowed_methods)]
    let status = Command::new(&rc_exe)
        .current_dir(&out_dir)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .map_err(|error| format!("failed to run {}: {error}", rc_exe.display()))?;
    if !status.success() {
        return Err(format!(
            "{} failed on {} with {status}",
            rc_exe.display(),
            rc_path.display()
        ));
    }
    println!("cargo:rustc-link-arg-bin={bin}={}", res_path.display());
    Ok(())
}

fn numeric_version(version: &str) -> String {
    let (core, pre) = version
        .split_once('-')
        .map_or((version, None), |(c, p)| (c, Some(p)));
    let mut parts = core.split('.');
    let major = parts
        .next()
        .and_then(|n| n.parse::<u16>().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .and_then(|n| n.parse::<u16>().ok())
        .unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|n| n.parse::<u16>().ok())
        .unwrap_or(0);
    let build = pre
        .and_then(|p| p.strip_prefix("nightly."))
        .and_then(|n| n.parse::<u16>().ok())
        .unwrap_or(0);
    format!("{major},{minor},{patch},{build}")
}

fn find_rc_exe() -> PathBuf {
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let arches: &[&str] = if target_arch == "aarch64" {
        &["arm64", "x64", "x86"]
    } else {
        &["x64", "arm64", "x86"]
    };
    for env_key in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Some(root) = std::env::var_os(env_key) else {
            continue;
        };
        let kits_bin = Path::new(&root).join("Windows Kits").join("10").join("bin");
        let Ok(entries) = std::fs::read_dir(&kits_bin) else {
            continue;
        };
        let mut versions: Vec<(Vec<u32>, PathBuf)> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .filter_map(|path| {
                let name = path.file_name()?.to_str()?;
                let nums: Option<Vec<u32>> = name.split('.').map(|s| s.parse().ok()).collect();
                Some((nums?, path))
            })
            .collect();
        versions.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, dir) in versions {
            for arch in arches {
                let candidate = dir.join(arch).join("rc.exe");
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    PathBuf::from("rc.exe")
}
