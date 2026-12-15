//! The service's half of an update. The installer the core downloaded sits in a folder the
//! person's programs can write, so the service copies it into its own, checks that copy against
//! the release key and runs the same copy. Once the installer starts the new service, it opens
//! the app again in the session that asked.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use minisign_verify::PublicKey;
use semver::Version;
use serde::{Deserialize, Serialize};
use sikemux_release::{Channel, Product, Update, UpdateSignature, LARGEST_FILE};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows_sys::Win32::System::RemoteDesktop::WTSQueryUserToken;

use sikemux_trust::{spawn, Integrity, Start, Token};

use crate::service::{quote, system_folder};
use crate::staging::{cleanup_entries, create_staged_file};

struct RemoveDirOnDrop(Option<PathBuf>);

impl RemoveDirOnDrop {
    fn keep(&mut self) {
        self.0 = None;
    }
}

impl Drop for RemoveDirOnDrop {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// A mark older than this belongs to an install that never started the service again.
const REOPEN_WITHIN: Duration = Duration::from_secs(10 * 60);
const APP: &str = "sikemux.exe";
/// One update at a time, since each empties the same folder.
static APPLYING: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize)]
struct Reopen {
    user: String,
    session: u32,
}

/// Runs the release's installer for `version`, read from `setup` with the asking person's
/// rights, once its copy matches `signature` and it is newer than this service.
pub(crate) fn apply(
    person: &Token,
    key: &PublicKey,
    setup: &Path,
    signature: &str,
    version: &str,
) -> Result<(), String> {
    let version = Version::parse(version.trim_start_matches('v'))
        .map_err(|error| format!("the update's version: {error}"))?;
    let update = Update {
        product: Product::Installer,
        version,
        running: Version::parse(env!("CARGO_PKG_VERSION")).map_err(|error| error.to_string())?,
        // The core asking has checked the channel, which is the person's to choose.
        channel: Channel::Nightly,
    };
    let signature = update.signature(signature)?;
    let _applying = APPLYING.lock().unwrap_or_else(|held| held.into_inner());
    let source = person
        .as_user(|| File::open(setup))
        .and_then(|opened| opened)
        .map_err(|error| format!("the installer: {error}"))?;
    let folder = updates()?;
    let staged = create_staged_file(&folder, &update.file()).map_err(|error| error.to_string())?;
    let stage_dir = staged.dir;
    let copy = staged.file_path;
    let mut cleanup = RemoveDirOnDrop(Some(stage_dir.clone()));
    // Declared after `cleanup` so the file handle closes before `cleanup` removes `stage_dir`.
    let mut written = staged.file;
    let copied = io::copy(&mut source.take(LARGEST_FILE + 1), &mut written)
        .map_err(|error| error.to_string())?;
    drop(written);
    if copied > LARGEST_FILE {
        return Err("the installer is larger than any release would be".into());
    }
    // Held, with no one else let in to write, until the installer has started from it.
    let mut held = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&copy)
        .map_err(|error| error.to_string())?;
    check(&mut held, key, &signature)?;
    let mark = Reopen {
        user: person.user().map_err(|error| error.to_string())?,
        session: person.session().map_err(|error| error.to_string())?,
    };
    let mark_file = reopen_mark()?;
    fs::write(
        &mark_file,
        serde_json::to_vec(&mark).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let started = run_installer(&copy, &stage_dir);
    drop(held);
    if let Err(error) = started {
        let _ = fs::remove_file(&mark_file);
        return Err(format!("the installer did not start: {error}"));
    }
    cleanup.keep();
    Ok(())
}

fn run_installer(copy: &Path, folder: &Path) -> io::Result<()> {
    let command_line = format!(
        "{} /VERYSILENT /SUPPRESSMSGBOXES /NORESTART",
        quote(copy.as_os_str()).map_err(io::Error::other)?
    );
    spawn(&Start {
        token: &Token::own()?,
        command_line: &command_line,
        inherit: &[],
        output: None,
        environment: None,
        directory: Some(&folder.to_string_lossy()),
        process_access: None,
        on_desktop: false,
    })?;
    Ok(())
}

/// Opens the app again for the person whose update the installer just put in place.
pub(crate) fn reopen_app(program: &Path) {
    let Ok(folder) = updates() else {
        return;
    };
    cleanup_entries(&folder);
    let _ = fs::remove_dir_all(folder);
    let Ok(mark_file) = reopen_mark() else {
        return;
    };
    let fresh = fs::metadata(&mark_file)
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age < REOPEN_WITHIN));
    let mark = fs::read(&mark_file);
    let _ = fs::remove_file(&mark_file);
    let Some(mark) = mark
        .ok()
        .filter(|_| fresh)
        .and_then(|bytes| serde_json::from_slice::<Reopen>(&bytes).ok())
    else {
        return;
    };
    if let Err(error) = open_app(program, &mark) {
        eprintln!("the app could not open again after the update: {error}");
    }
}

fn open_app(program: &Path, mark: &Reopen) -> io::Result<()> {
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: the call writes one handle, owned by the token below, or fails.
    if unsafe { WTSQueryUserToken(mark.session, &mut handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `WTSQueryUserToken` succeeded and returned an owned token handle.
    let token = Token::from_owned(unsafe { OwnedHandle::from_raw_handle(handle) });
    if token.user()? != mark.user {
        return Err(io::Error::other(
            "someone else is signed in to that session now",
        ));
    }
    if token.integrity()? != Integrity::Medium {
        return Err(io::Error::other("the session's token is not at Medium"));
    }
    let folder = program
        .parent()
        .ok_or_else(|| io::Error::other("the service has no folder"))?;
    let command_line = quote(folder.join(APP).as_os_str()).map_err(io::Error::other)?;
    spawn(&Start {
        token: &token,
        command_line: &command_line,
        inherit: &[],
        output: None,
        environment: None,
        directory: Some(&folder.to_string_lossy()),
        process_access: None,
        on_desktop: true,
    })?;
    Ok(())
}

fn check(file: &mut File, key: &PublicKey, signature: &UpdateSignature) -> Result<(), String> {
    let mut check = signature.check(key)?;
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        let read = file.read(&mut chunk).map_err(|error| error.to_string())?;
        let Some(bytes) = chunk.get(..read).filter(|bytes| !bytes.is_empty()) else {
            return check.finish();
        };
        check.update(bytes);
    }
}

/// Inside the service's own profile, which only it and administrators can write.
fn own_folder() -> io::Result<PathBuf> {
    Ok(system_folder()?.join(r"config\systemprofile\AppData\Local\Sikemux"))
}

fn updates() -> Result<PathBuf, String> {
    own_folder()
        .map(|folder| folder.join("update"))
        .map_err(|error| error.to_string())
}

fn reopen_mark() -> Result<PathBuf, String> {
    let folder = own_folder().map_err(|error| error.to_string())?;
    fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    Ok(folder.join("reopen.json"))
}
