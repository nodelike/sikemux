//! Stages each Windows update installer in a fresh directory under the service's
//! own update folder so a still-locked previous installer or antivirus handle
//! never fails handover with `ERROR_FILE_EXISTS` (os error 80).

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);
const MAX_STAGE_ATTEMPTS: u32 = 16;

pub(crate) struct StagedCopy {
    pub(crate) dir: PathBuf,
    pub(crate) file_path: PathBuf,
    pub(crate) file: File,
}

/// Removes as many stale files and subdirectories inside `root` as the OS allows,
/// ignoring entries still held open by a previous installer or antivirus scanner.
pub(crate) fn cleanup_entries(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {
                let _ = fs::remove_dir_all(&path);
            }
            _ => {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

/// Creates a fresh staging directory inside `root` and opens a brand-new file
/// `file_name` inside it with `File::create_new`.
pub(crate) fn create_staged_file(root: &Path, file_name: &str) -> io::Result<StagedCopy> {
    fs::create_dir_all(root)?;
    cleanup_entries(root);
    let pid = std::process::id();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    for _ in 0..MAX_STAGE_ATTEMPTS {
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = root.join(format!("stage-{pid}-{stamp}-{seq}"));
        match fs::create_dir(&dir) {
            Ok(()) => {
                let file_path = dir.join(file_name);
                match File::create_new(&file_path) {
                    Ok(file) => {
                        return Ok(StagedCopy {
                            dir,
                            file_path,
                            file,
                        });
                    }
                    Err(error) => {
                        let _ = fs::remove_dir_all(&dir);
                        return Err(error);
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a unique update staging directory",
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{cleanup_entries, create_staged_file};

    fn unique_temp_root(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "sikemux-trust-service-{label}-{}-{stamp}",
            std::process::id()
        ))
    }

    #[test]
    fn stages_new_installer_even_when_previous_file_exists_in_root() {
        let root = unique_temp_root("existing-file");
        fs::create_dir_all(&root).expect("create temp root");
        let stale_direct = root.join("Sikemux_0.6.4_x64-setup.exe");
        fs::write(&stale_direct, b"old-installer").expect("write stale direct installer");
        let stale_dir = root.join("stage-old");
        fs::create_dir_all(&stale_dir).expect("create stale dir");
        fs::write(stale_dir.join("Sikemux_0.6.4_x64-setup.exe"), b"old")
            .expect("write stale staged installer");

        let mut first =
            create_staged_file(&root, "Sikemux_0.6.4_x64-setup.exe").expect("stage first copy");
        first.file.write_all(b"new-installer-1").expect("write 1");
        assert_eq!(first.file_path.parent(), Some(first.dir.as_path()));
        assert_eq!(first.dir.parent(), Some(root.as_path()));
        assert!(!stale_direct.exists());
        assert!(!stale_dir.exists());

        // A second attempt while another staged copy is still present gets its own unique folder.
        let mut second =
            create_staged_file(&root, "Sikemux_0.6.4_x64-setup.exe").expect("stage second copy");
        second.file.write_all(b"new-installer-2").expect("write 2");
        assert_ne!(first.dir, second.dir);
        assert_ne!(first.file_path, second.file_path);
        assert_eq!(
            fs::read(&second.file_path).expect("read second"),
            b"new-installer-2"
        );

        cleanup_entries(&root);
        let _ = fs::remove_dir_all(&root);
    }
}
