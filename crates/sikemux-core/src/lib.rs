//! The background process that owns Sikemux terminals and chat agents, so
//! they outlive the window. `sikemux core` runs [`server`]; the app talks to
//! it with [`client`].

pub use sikemux_accounts as accounts;
#[cfg(unix)]
use sikemux_agents::agent_shell;
pub use sikemux_agents::{acp, agent_catalog, harness, skills};
pub use sikemux_agents::{agent_accounts, git, git_guard, launch, sessions};
pub use sikemux_base::{cut, download, http, runtime};
use sikemux_corekit::{backoff, flights, text};
pub use sikemux_corekit::{
    build, cli, frozen, fuzzy, host_update, release_feed, releases, trailers,
};
pub use sikemux_corekit::{client, join, push, timeout, waiting};
pub use sikemux_corekit::{default_socket_path, SOCKET_ENV};
pub use sikemux_git::files;
pub use sikemux_pages as pages;
pub use sikemux_tasks as tasks;
pub mod cloud_state;
pub mod server;
pub use server::work_graph;
pub mod spill;
