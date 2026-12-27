//! Which program is on the other end of a connection to the core's socket.
//! Agents run as the same user with a shell and can read any file the app
//! can, so no secret tells Sikemux's own window and notch from them; the
//! kernel's word on the peer's code does.
//!
//! On macOS a core signed by Sikemux's team trusts only peers its team signed
//! as the app or the notch. A build without that signature, such as a dev or
//! community build, cannot ask for it, so it trusts the app and notch at their
//! paths in the bundle or build it runs from. On Linux that path is all there is, and it is
//! weaker: a process can connect and then `exec` the app, keeping the
//! connection. The installed core trusts only the AppImage unpacked beside it, never one
//! running from its own mount, which any program could make. A dev build also trusts the
//! program that started it, such as a test.
//!
//! On Windows the path is all there is too. A process cannot become another program there, but
//! any process of the same user may write into another's memory, so a program that reaches into
//! the running app passes as the app; nothing on Windows tells the two apart.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use sikemux_client::local::{Connection, Peer as Credentials};
use sikemux_process::lanes::{self, Lane};

use super::access::Peer;
use crate::host_update;

/// The window's executable, beside the core's own in a build.
const APP: &str = sikemux_process::names::APP_EXECUTABLE;
const TUI: &str = sikemux_process::names::TUI_EXECUTABLE;
const BROWSERD: &str = sikemux_process::names::BROWSERD_EXECUTABLE;
const BUNDLED_APP: &str = "Contents/MacOS/sikemux";
pub const BUNDLED_NOTCH: &str = "Contents/Helpers/Sikemux Notch.app";
pub const NOTCH_EXECUTABLE: &str = "Contents/MacOS/sikemux-notch";
/// The notch beside a dev build's own binary, which acts as its app.
const DEV_NOTCH: [&str; 2] = [
    "Sikemux Notch Dev.app",
    "Sikemux Notch Dev.app/Contents/MacOS/sikemux-notch",
];

struct Trust {
    team_signed: bool,
    /// Empty for a core its team signed, which never trusts a path.
    app_paths: Vec<PathBuf>,
    /// Terminal client paths trusted in unsigned/dev builds when not descended from an agent.
    tui_paths: Vec<PathBuf>,
    /// Standalone headless browser daemon paths trusted outside agent trees.
    browserd_paths: Vec<PathBuf>,
    /// Own executable path for unsigned/dev builds so `sikemux restart` authenticates.
    own_path: Option<PathBuf>,
    /// True when this core runs from an installed Linux system or overlay location.
    installed_linux_core: bool,
    #[cfg(windows)]
    starter: Option<Starter>,
}

#[cfg(windows)]
struct Starter {
    pid: u32,
    started: u64,
}

static TRUST: OnceLock<Trust> = OnceLock::new();

/// Settles what this core trusts from its own code as it started, before an
/// update can replace the files it ran from.
pub fn settle() {
    trust();
}

fn trust() -> &'static Trust {
    TRUST.get_or_init(|| {
        let team_signed = platform::own_code_signed_by_team();
        let own = own_executable();
        let installed_linux_core = cfg!(target_os = "linux")
            && !team_signed
            && own.as_deref().is_some_and(host_update::is_installed_core);
        let app_paths = match &own {
            Some(own) if !team_signed => app_paths_beside(own),
            _ => Vec::new(),
        };
        let tui_paths = match &own {
            Some(own) if !team_signed => tui_paths_beside(own),
            _ => Vec::new(),
        };
        let browserd_paths = match &own {
            Some(own) if !team_signed => browserd_paths_beside(own),
            _ => Vec::new(),
        };
        let own_path = (!team_signed).then_some(own).flatten();
        #[cfg(windows)]
        let starter = if cfg!(debug_assertions) && !team_signed {
            starter(own_path.as_deref())
        } else {
            None
        };
        Trust {
            team_signed,
            app_paths,
            tui_paths,
            browserd_paths,
            own_path,
            installed_linux_core,
            #[cfg(windows)]
            starter,
        }
    })
}

fn app_paths_beside(own: &Path) -> Vec<PathBuf> {
    let Some(directory) = own.parent() else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    match sikemux_process::paths::app_bundle_of_core(own) {
        Some(bundle) => {
            let notch = bundle.join(BUNDLED_NOTCH);
            paths.extend([
                bundle.join(BUNDLED_APP),
                bundle.to_path_buf(),
                notch.join(NOTCH_EXECUTABLE),
                notch,
            ]);
        }
        None => paths.push(directory.join(APP)),
    }
    if host_update::is_installed_core(own) {
        paths.push(Path::new(host_update::INSTALLED_APP).join(host_update::INSTALLED_APP_PROGRAM));
        paths.push(PathBuf::from(host_update::SYSTEM_APP));
    }
    if cfg!(debug_assertions) {
        paths.extend(DEV_NOTCH.iter().map(|dev| directory.join(dev)));
        // Joined by part: a canonical Windows path takes no `/` as a separator.
        paths.push(
            directory
                .join("examples")
                .join(format!("remote{}", std::env::consts::EXE_SUFFIX)),
        );
    }
    paths
}

fn tui_paths_beside(own: &Path) -> Vec<PathBuf> {
    let Some(directory) = own.parent() else {
        return Vec::new();
    };
    let mut paths = vec![directory.join(TUI)];
    if host_update::is_installed_core(own) {
        paths.push(PathBuf::from(host_update::SYSTEM_TUI));
    }
    paths
}

fn browserd_paths_beside(own: &Path) -> Vec<PathBuf> {
    let Some(directory) = own.parent() else {
        return Vec::new();
    };
    let mut paths = vec![directory.join(BROWSERD)];
    if cfg!(debug_assertions) && directory.file_name().is_some_and(|name| name == "deps") {
        if let Some(parent) = directory.parent() {
            paths.push(parent.join(BROWSERD));
        }
    }
    if host_update::is_installed_core(own) {
        paths.push(PathBuf::from(host_update::SYSTEM_BROWSERD));
    }
    paths
}

/// The process on the other end of a connection from this host.
pub fn pid(stream: &Connection) -> Option<u32> {
    sikemux_client::local::peer(stream).map(|credentials| credentials.pid())
}

pub struct LocalIdentity {
    pub peer: Peer,
    /// True for `Peer::App` or a verified Sikemux binary (such as `sikemux restart`).
    pub sikemux_binary: bool,
}

pub async fn identify(stream: &Connection) -> Peer {
    identify_local(stream).await.peer
}

pub async fn identify_local(stream: &Connection) -> LocalIdentity {
    let Some(credentials) = sikemux_client::local::peer(stream) else {
        return LocalIdentity {
            peer: Peer::Local,
            sikemux_binary: false,
        };
    };
    if outranks_core(&credentials) || credentials.pid() == std::process::id() {
        return LocalIdentity {
            peer: Peer::App,
            sikemux_binary: true,
        };
    }
    lanes::run(Lane::Auth, "local_peer", move || classify(&credentials))
        .await
        .unwrap_or(LocalIdentity {
            peer: Peer::Local,
            sikemux_binary: false,
        })
}

/// Whether this core tells its app by the code signature, which nothing on
/// this host can forge, rather than by where the program lives.
pub fn app_is_signed() -> bool {
    trust().team_signed
}

const PEER_CACHE_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PeerKey {
    pid: u32,
    started: u64,
    #[cfg(target_os = "macos")]
    audit_token: [u32; 8],
}

struct PeerCache {
    limit: usize,
    entries: VecDeque<(PeerKey, Examined)>,
}

impl PeerCache {
    fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            entries: VecDeque::new(),
        }
    }

    fn get(&mut self, key: &PeerKey) -> Option<Examined> {
        let index = self.entries.iter().position(|(stored, _)| stored == key)?;
        let entry = self.entries.remove(index)?;
        let examined = entry.1.clone();
        self.entries.push_back(entry);
        Some(examined)
    }

    fn insert(&mut self, key: PeerKey, examined: Examined) {
        if let Some(index) = self.entries.iter().position(|(stored, _)| stored == &key) {
            self.entries.remove(index);
        } else if self.entries.len() >= self.limit {
            self.entries.pop_front();
        }
        self.entries.push_back((key, examined));
    }
}

fn peer_cache() -> &'static Mutex<PeerCache> {
    static CACHE: OnceLock<Mutex<PeerCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(PeerCache::new(PEER_CACHE_LIMIT)))
}

fn peer_key(credentials: &Credentials) -> Option<PeerKey> {
    let pid = credentials.pid();
    let started = sikemux_process::procs::started(pid)?;
    Some(PeerKey {
        pid,
        started,
        #[cfg(target_os = "macos")]
        audit_token: *credentials.audit_token(),
    })
}

fn examine_cached(credentials: &Credentials) -> Examined {
    let key = peer_key(credentials);
    if let Some(key) = key {
        let mut cache = peer_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(examined) = cache.get(&key) {
            return examined;
        }
    }
    let examined = platform::examine(credentials);
    if let Some(key) = key {
        let mut cache = peer_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.insert(key, examined.clone());
    }
    examined
}

/// Root may do anything on this host already, so it acts as the app, unless
/// the core runs as root and its agents do too.
fn classify(credentials: &Credentials) -> LocalIdentity {
    let pid = credentials.pid();
    let trust = trust();
    if outranks_core(credentials)
        || pid == std::process::id()
        || cfg!(debug_assertions) && !trust.team_signed && is_starter(trust, pid)
    {
        return LocalIdentity {
            peer: Peer::App,
            sikemux_binary: true,
        };
    }
    let examined = examine_cached(credentials);
    if examined.signed_app {
        return LocalIdentity {
            peer: Peer::App,
            sikemux_binary: true,
        };
    }
    let matches_app_path = examined.program.as_ref().is_some_and(|program| {
        trust.app_paths.contains(program)
            || (trust.installed_linux_core && trusted_overlay_app(program))
    });
    if matches_app_path {
        return LocalIdentity {
            peer: Peer::App,
            sikemux_binary: true,
        };
    }
    let matches_tui = examined.signed_tui
        || examined.program.as_ref().is_some_and(|program| {
            trust.tui_paths.contains(program)
                || (trust.installed_linux_core && trusted_overlay_tui(program))
        });
    if matches_tui {
        return tui_identity(pid);
    }
    let matches_browserd = examined.program.as_ref().is_some_and(|program| {
        trust.browserd_paths.contains(program)
            || (trust.installed_linux_core && trusted_overlay_browserd(program))
    });
    if matches_browserd {
        return tui_identity(pid);
    }
    let matches_own_path = examined.program.as_ref().is_some_and(|program| {
        trust.own_path.as_ref() == Some(program)
            || (trust.installed_linux_core && trusted_overlay_core(program))
    });
    LocalIdentity {
        peer: Peer::Local,
        sikemux_binary: examined.signed_team || matches_own_path,
    }
}

/// Grants `Peer::App` to `sikemux-tui` only outside active agent process trees.
/// An agent spawning `sikemux-tui` inside a PTY is downgraded to read-only `Peer::Local`.
fn tui_identity(pid: u32) -> LocalIdentity {
    let descended_from_agent = sikemux_agents::callers::agent_of(pid).is_some();
    LocalIdentity {
        peer: if descended_from_agent {
            Peer::Local
        } else {
            Peer::App
        },
        sikemux_binary: true,
    }
}

#[cfg(unix)]
fn trusted_overlay_tui(program: &Path) -> bool {
    is_trusted_overlay_tui_under(
        Path::new(host_update::OVERLAY_ROOT),
        Path::new(host_update::VERSIONS_DIR),
        program,
        0,
    )
}

#[cfg(not(unix))]
fn trusted_overlay_tui(_program: &Path) -> bool {
    false
}

#[cfg(unix)]
fn is_trusted_overlay_tui_under(
    overlay_root: &Path,
    versions_dir: &Path,
    program: &Path,
    expected_uid: u32,
) -> bool {
    host_update::is_overlay_tui_under(versions_dir, program)
        && is_owned_and_protected(overlay_root, program, expected_uid)
}

#[cfg(unix)]
fn trusted_overlay_browserd(program: &Path) -> bool {
    is_trusted_overlay_browserd_under(
        Path::new(host_update::OVERLAY_ROOT),
        Path::new(host_update::VERSIONS_DIR),
        program,
        0,
    )
}

#[cfg(not(unix))]
fn trusted_overlay_browserd(_program: &Path) -> bool {
    false
}

#[cfg(unix)]
fn is_trusted_overlay_browserd_under(
    overlay_root: &Path,
    versions_dir: &Path,
    program: &Path,
    expected_uid: u32,
) -> bool {
    host_update::is_overlay_browserd_under(versions_dir, program)
        && is_owned_and_protected(overlay_root, program, expected_uid)
}

#[cfg(unix)]
fn trusted_overlay_app(program: &Path) -> bool {
    is_trusted_overlay_app_under(
        Path::new(host_update::OVERLAY_ROOT),
        Path::new(host_update::VERSIONS_DIR),
        program,
        0,
    )
}

#[cfg(not(unix))]
fn trusted_overlay_app(_program: &Path) -> bool {
    false
}

#[cfg(unix)]
fn trusted_overlay_core(program: &Path) -> bool {
    (program == Path::new(host_update::SYSTEM_CORE)
        && is_owned_and_protected(Path::new(host_update::SYSTEM_ROOT), program, 0))
        || (host_update::is_overlay_core_under(Path::new(host_update::VERSIONS_DIR), program)
            && is_owned_and_protected(Path::new(host_update::OVERLAY_ROOT), program, 0))
}

#[cfg(not(unix))]
fn trusted_overlay_core(_program: &Path) -> bool {
    false
}

#[cfg(unix)]
fn is_trusted_overlay_app_under(
    overlay_root: &Path,
    versions_dir: &Path,
    program: &Path,
    expected_uid: u32,
) -> bool {
    host_update::is_overlay_app_under(versions_dir, program)
        && is_owned_and_protected(overlay_root, program, expected_uid)
}

/// Checks `program` is a regular file and every entry from `program` up to `root` is owned by
/// `expected_uid` with no group or world write bits, so an unprivileged peer cannot forge it.
#[cfg(unix)]
fn is_owned_and_protected(root: &Path, program: &Path, expected_uid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::metadata(program) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let mut cursor = Some(program);
    while let Some(path) = cursor {
        let Ok(entry) = std::fs::symlink_metadata(path) else {
            return false;
        };
        if entry.uid() != expected_uid || entry.mode() & 0o022 != 0 {
            return false;
        }
        if path == root {
            return true;
        }
        cursor = path.parent();
    }
    false
}

#[cfg(unix)]
fn outranks_core(credentials: &Credentials) -> bool {
    // SAFETY: geteuid takes nothing and cannot fail.
    let core_is_root = unsafe { libc::geteuid() } == 0;
    credentials.uid() == 0 && !core_is_root
}

/// Only this user can open the core's pipe, so no peer outranks the core.
#[cfg(windows)]
fn outranks_core(_credentials: &Credentials) -> bool {
    false
}

#[cfg(unix)]
fn is_starter(_trust: &Trust, pid: u32) -> bool {
    pid == std::os::unix::process::parent_id()
}

#[cfg(windows)]
fn is_starter(trust: &Trust, pid: u32) -> bool {
    trust.starter.as_ref().is_some_and(|starter| {
        starter.pid == pid && sikemux_process::procs::started(pid) == Some(starter.started)
    })
}

#[cfg(windows)]
fn watcher_starter(parent: u32, parent_started: u64, own: &Path) -> Option<Starter> {
    let args = sikemux_process::procs::command_line(parent)?;
    let program = sikemux_process::files::real_path(args.first()?).ok()?;
    if program != own || args.get(1).map(String::as_str) != Some("--start-core") {
        return None;
    }
    let (starter, _) = sikemux_process::procs::parent(parent)?;
    let starter_started = sikemux_process::procs::started(starter)?;
    (starter_started <= parent_started).then_some(Starter {
        pid: starter,
        started: starter_started,
    })
}

#[cfg(windows)]
fn starter(own_path: Option<&Path>) -> Option<Starter> {
    let (parent, own_started) = sikemux_process::procs::parent(std::process::id())?;
    let parent_started = sikemux_process::procs::started(parent)?;
    if parent_started > own_started {
        return None;
    }
    own_path
        .and_then(|own| watcher_starter(parent, parent_started, own))
        .or(Some(Starter {
            pid: parent,
            started: parent_started,
        }))
}

fn own_executable() -> Option<PathBuf> {
    sikemux_process::files::real_path(std::env::current_exe().ok()?).ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Examined {
    /// Signed by Sikemux's team as its app or notch.
    signed_app: bool,
    /// Signed by Sikemux's team as its terminal client (`sikemux-tui`).
    signed_tui: bool,
    /// Signed by Sikemux's team (any Sikemux binary, including the CLI).
    signed_team: bool,
    program: Option<PathBuf>,
}

#[cfg(target_os = "macos")]
mod platform {
    use core_foundation::base::TCFType;
    use core_foundation::data::CFData;
    use security_framework::os::macos::code_signing::{
        Flags, GuestAttributes, SecCode, SecRequirement,
    };

    use super::{Credentials, Examined};

    macro_rules! team {
        () => {
            r#"anchor apple generic and certificate leaf[subject.OU] = "D577WD6Z5U""#
        };
    }

    /// Signed by Sikemux's team as its app or its notch, never as the core
    /// agents run as their `sikemux` command.
    const SIGNED_APP: &str = concat!(
        team!(),
        r#" and (identifier "com.nodelike.sikemux" or identifier "com.nodelike.sikemux.notch")"#
    );

    const SIGNED_TUI: &str = concat!(team!(), r#" and identifier "com.nodelike.sikemux.tui""#);

    pub fn own_code_signed_by_team() -> bool {
        let Ok(code) = SecCode::for_self(Flags::NONE) else {
            return false;
        };
        team!()
            .parse::<SecRequirement>()
            .is_ok_and(|requirement| code.check_validity(Flags::NONE, &requirement).is_ok())
    }

    pub fn examine(credentials: &Credentials) -> Examined {
        let token: Vec<u8> = credentials
            .audit_token()
            .iter()
            .flat_map(|word| word.to_ne_bytes())
            .collect();
        let token = CFData::from_buffer(&token);
        let mut attributes = GuestAttributes::new();
        attributes.set_audit_token(token.as_concrete_TypeRef());
        let Ok(code) = SecCode::copy_guest_with_attribues(None, &attributes, Flags::NONE) else {
            return Examined {
                signed_app: false,
                signed_tui: false,
                signed_team: false,
                program: None,
            };
        };
        let signed_app = SIGNED_APP
            .parse::<SecRequirement>()
            .is_ok_and(|requirement| code.check_validity(Flags::NONE, &requirement).is_ok());
        let signed_tui = !signed_app
            && SIGNED_TUI
                .parse::<SecRequirement>()
                .is_ok_and(|requirement| code.check_validity(Flags::NONE, &requirement).is_ok());
        let signed_team = signed_app
            || signed_tui
            || team!()
                .parse::<SecRequirement>()
                .is_ok_and(|requirement| code.check_validity(Flags::NONE, &requirement).is_ok());
        let program = (!signed_app && !signed_tui)
            .then(|| {
                sikemux_process::files::real_path(code.path(Flags::NONE).ok()?.to_path()?).ok()
            })
            .flatten();
        Examined {
            signed_app,
            signed_tui,
            signed_team,
            program,
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::{Credentials, Examined};

    pub fn own_code_signed_by_team() -> bool {
        false
    }

    pub fn examine(credentials: &Credentials) -> Examined {
        Examined {
            signed_app: false,
            signed_tui: false,
            signed_team: false,
            program: credentials
                .program()
                .and_then(|program| sikemux_process::files::real_path(program).ok()),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;

    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn overlay_app_trust_requires_canonical_version_path_and_safe_permissions() {
        let dir = TempDir(
            std::env::temp_dir().join(format!("sikemux-local-peer-test-{}", std::process::id())),
        );
        let _ = fs::remove_dir_all(&dir.0);
        let root = dir.0.join("sikemux");
        let versions = root.join("versions");
        let ver = versions.join("0.6.4-nightly.10");
        let app = ver.join("sikemux");
        let appimage_dir = ver.join("app/usr/bin");
        let appimage_app = appimage_dir.join("sikemux");
        fs::create_dir_all(&appimage_dir).unwrap();
        fs::write(&app, b"elf").unwrap();
        fs::write(&appimage_app, b"elf").unwrap();
        for folder in [
            &root,
            &versions,
            &ver,
            &ver.join("app"),
            &ver.join("app/usr"),
            &appimage_dir,
        ] {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&appimage_app, fs::Permissions::from_mode(0o755)).unwrap();
        let uid = fs::metadata(&app).unwrap().uid();

        assert!(is_trusted_overlay_app_under(&root, &versions, &app, uid));
        assert!(is_trusted_overlay_app_under(
            &root,
            &versions,
            &appimage_app,
            uid
        ));
        assert!(!is_trusted_overlay_app_under(
            &root,
            &versions,
            &app,
            uid.wrapping_add(1)
        ));

        fs::set_permissions(&app, fs::Permissions::from_mode(0o775)).unwrap();
        assert!(!is_trusted_overlay_app_under(&root, &versions, &app, uid));
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();

        fs::set_permissions(&ver, fs::Permissions::from_mode(0o775)).unwrap();
        assert!(!is_trusted_overlay_app_under(&root, &versions, &app, uid));
    }

    #[test]
    fn tui_identity_downgrades_agent_descendants_to_local() {
        let mut child = sikemux_process::user_environment::command("/bin/sh")
            .args(["-c", "sleep 2"])
            .spawn()
            .unwrap();
        let pid = child.id();
        assert_eq!(tui_identity(pid).peer, Peer::App);
        sikemux_agents::callers::started(pid, "agent-tui-auth-test");
        let downgraded = tui_identity(pid);
        assert_eq!(downgraded.peer, Peer::Local);
        assert!(downgraded.sikemux_binary);
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn peer_cache_hits_invalidates_on_start_time_and_evicts_oldest() {
        fn key(pid: u32, started: u64) -> PeerKey {
            PeerKey {
                pid,
                started,
                #[cfg(target_os = "macos")]
                audit_token: [pid, started as u32, 0, 0, 0, 0, 0, 0],
            }
        }
        fn sample(signed_app: bool, tag: &str) -> Examined {
            Examined {
                signed_app,
                signed_tui: false,
                signed_team: signed_app,
                program: Some(PathBuf::from(tag)),
            }
        }

        let mut cache = PeerCache::new(2);
        let k1 = key(100, 10);
        let k2 = key(200, 20);
        let k3 = key(300, 30);

        cache.insert(k1, sample(true, "app"));
        cache.insert(k2, sample(false, "cli"));

        // Touch k1 so k2 becomes least-recently used.
        assert_eq!(cache.get(&k1), Some(sample(true, "app")));
        // Reused PID with a different start time misses the cache.
        assert_eq!(cache.get(&key(100, 11)), None);

        // Inserting k3 evicts k2 (LRU), keeping k1 and k3.
        cache.insert(k3, sample(false, "other"));
        assert_eq!(cache.get(&k2), None);
        assert_eq!(cache.get(&k1), Some(sample(true, "app")));
        assert_eq!(cache.get(&k3), Some(sample(false, "other")));
    }
}
