#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::panic,
    clippy::unreachable,
    clippy::unwrap_used,
    reason = "a failing test helper is meant to panic"
)]

//! Unified integration test binary for `sikemux-core` so Cargo links one
//! binary instead of one per test file.

#[cfg(unix)]
mod folded;

#[cfg(unix)]
mod test_env {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    const ACCOUNT_VARIABLES: [&str; 4] = [
        "HOME",
        "CLAUDE_CONFIG_DIR",
        "CODEX_HOME",
        "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    ];

    struct IsolatedHome {
        home: PathBuf,
        persons_account: Vec<(String, OsString)>,
    }

    fn state() -> &'static IsolatedHome {
        static STATE: OnceLock<IsolatedHome> = OnceLock::new();
        STATE.get_or_init(|| {
            let persons_account = ACCOUNT_VARIABLES
                .iter()
                .filter_map(|name| Some(((*name).to_owned(), std::env::var_os(name)?)))
                .collect();
            for name in ACCOUNT_VARIABLES {
                std::env::remove_var(name);
            }
            let home = tempfile::tempdir().expect("home").keep();
            std::env::set_var("HOME", &home);
            IsolatedHome {
                home,
                persons_account,
            }
        })
    }

    pub fn isolated_home() -> &'static Path {
        &state().home
    }

    pub fn persons_account() -> &'static Vec<(String, OsString)> {
        &state().persons_account
    }
}

#[cfg(unix)]
mod agent_view;
#[cfg(unix)]
mod chat;
#[cfg(unix)]
mod chief;
#[cfg(unix)]
mod closed_chat_history;
#[cfg(unix)]
mod core;
#[cfg(unix)]
mod custom_agents;
mod evidence_gate;
#[cfg(unix)]
mod handoff;
#[cfg(unix)]
mod hosts;
#[cfg(unix)]
mod landing;
#[cfg(unix)]
mod memory_durability;
#[cfg(unix)]
mod native;
#[cfg(unix)]
mod relay;
#[cfg(unix)]
mod remote;
#[cfg(unix)]
mod tools;
#[cfg(unix)]
mod upgrade;
