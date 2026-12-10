//! Secrets in files, one per service and account under a folder only the
//! person can open: `~/.config/sikemux/secrets` for a development build, or
//! the folder the guarded store keeps them in.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::{KeychainError, KeychainResult};

fn failed(error: impl std::fmt::Display) -> KeychainError {
    KeychainError::Failed(format!("the saved secrets could not be reached: {error}"))
}

pub(crate) fn home_root() -> KeychainResult<PathBuf> {
    sikemux_process::paths::config_dir()
        .map(|dir| dir.join("secrets"))
        .ok_or_else(|| failed("there is no home folder"))
}

/// Windows reads `:` in a file name as a drive or a hidden stream. No name may hold `%`, so the
/// swapped name is never another entry's.
fn file_name(name: &str) -> String {
    if cfg!(windows) {
        name.replace(':', "%3A")
    } else {
        name.to_owned()
    }
}

fn entry(root: &Path, service: &str, account: &str) -> PathBuf {
    root.join(file_name(service)).join(file_name(account))
}

pub(crate) fn read(root: &Path, service: &str, account: &str) -> KeychainResult<Option<String>> {
    let Some(bytes) = read_bytes(root, service, account)? else {
        return Ok(None);
    };
    let secret = String::from_utf8(bytes).map_err(failed)?;
    Ok(Some(secret.trim().to_owned()).filter(|secret| !secret.is_empty()))
}

pub(crate) fn write(root: &Path, service: &str, account: &str, secret: &str) -> KeychainResult<()> {
    write_bytes(root, service, account, secret.as_bytes())
}

pub(crate) fn read_bytes(
    root: &Path,
    service: &str,
    account: &str,
) -> KeychainResult<Option<Vec<u8>>> {
    match std::fs::read(entry(root, service, account)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(failed(error)),
    }
}

pub(crate) fn write_bytes(
    root: &Path,
    service: &str,
    account: &str,
    bytes: &[u8],
) -> KeychainResult<()> {
    let folder = root.join(file_name(service));
    std::fs::create_dir_all(&folder).map_err(failed)?;
    #[cfg(unix)]
    for dir in [root, &folder] {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(failed)?;
    }
    sikemux_process::files::write_atomic(&entry(root, service, account), bytes, true)
        .map_err(failed)
}

pub(crate) fn delete(root: &Path, service: &str, account: &str) -> KeychainResult<()> {
    match std::fs::remove_file(entry(root, service, account)) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(failed(error)),
        _ => Ok(()),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::expect_used)]
    fn a_name_with_a_colon_saves_reads_and_deletes() {
        let root = std::env::temp_dir().join(format!("sikemux-keychain-{}", std::process::id()));
        for (service, account) in [("sikemux-remote-mcp", "mcp:probe"), ("x:probe", "x:probe")] {
            write(&root, service, account, "s3cret-value").expect("saves");
            assert_eq!(
                read(&root, service, account).expect("reads").as_deref(),
                Some("s3cret-value")
            );
            delete(&root, service, account).expect("deletes");
            assert_eq!(read(&root, service, account).expect("reads"), None);
        }
        std::fs::remove_dir_all(&root).expect("clears");
    }
}
