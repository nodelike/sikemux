use std::path::PathBuf;

use sikemux_hostkit::cli_paths;
use sikemux_hostkit::login_item::{self, CoreLaunch, IDENTIFIER};

pub struct Home {
    pub socket: PathBuf,
    pub(super) launch: Option<CoreLaunch>,
    pub(super) build: Option<sikemux_wire::protocol::BuildIdentity>,
    pub(super) manifest_dir: Option<PathBuf>,
}

impl Home {
    pub fn of(build: sikemux_wire::protocol::BuildIdentity) -> Self {
        let folders = Folders::of_this_system();
        let socket = sikemux_corekit::default_socket_path().unwrap_or_default();
        let launch = cli_paths::cli_executable_path().map(|binary| CoreLaunch {
            binary,
            socket: socket.clone(),
            log: folders
                .as_ref()
                .map_or_else(std::env::temp_dir, |folders| folders.logs.clone())
                .join("core.log"),
            args: login_item::core_args(folders.as_ref().map(|folders| folders.data.clone())),
        });
        Self {
            socket,
            launch,
            build: Some(build),
            manifest_dir: folders.map(|folders| folders.config.join("agent-detection")),
        }
    }

    pub fn at(socket: PathBuf) -> Self {
        Self {
            socket,
            launch: None,
            build: None,
            manifest_dir: None,
        }
    }
}

pub(crate) fn logs_dir() -> Option<PathBuf> {
    Folders::of_this_system().map(|folders| folders.logs)
}

pub(crate) fn data_dir() -> Option<PathBuf> {
    Folders::of_this_system().map(|folders| folders.data)
}

struct Folders {
    data: PathBuf,
    config: PathBuf,
    logs: PathBuf,
}

impl Folders {
    #[cfg(target_os = "macos")]
    fn of_this_system() -> Option<Self> {
        let library = sikemux_process::paths::home()?.join("Library");
        let support = library.join("Application Support").join(IDENTIFIER);
        Some(Self {
            data: support.clone(),
            config: support,
            logs: library.join("Logs").join(IDENTIFIER),
        })
    }

    #[cfg(not(target_os = "macos"))]
    fn of_this_system() -> Option<Self> {
        let home = sikemux_process::paths::home()?;
        let base = |variable: &str, fallback: &str| {
            sikemux_process::paths::env_path(variable)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
        };
        let data = base("XDG_DATA_HOME", ".local/share").join(IDENTIFIER);
        Some(Self {
            logs: data.join("logs"),
            config: base("XDG_CONFIG_HOME", ".config").join(IDENTIFIER),
            data,
        })
    }
}

pub(super) fn forced_update_marker() -> Option<PathBuf> {
    Folders::of_this_system().map(|folders| folders.logs.join("core-update-forced"))
}

pub fn force_next_core_update() {
    let Some(marker) = forced_update_marker() else {
        return;
    };
    let written = marker
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&marker, b""));
    if let Err(error) = written {
        eprintln!("sikemux: the core will wait for its chats before it updates: {error}");
    }
}

pub(super) fn start_at_login(home: &Home, remote_on: Option<bool>) {
    let (Some(enabled), Some(launch)) = (remote_on, home.launch.clone()) else {
        return;
    };
    sikemux_base::runtime::spawn_blocking(move || {
        login_item::sync(IDENTIFIER, Some(&launch), enabled)
    });
}

pub fn utc_offset_minutes() -> i32 {
    chrono::Local::now().offset().local_minus_utc() / 60
}
