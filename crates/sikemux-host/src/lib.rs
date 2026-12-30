//! The `sikemux` command: the core a host runs, and the CLI, `$EDITOR` and
//! agent tools beside it. It never links the app's window, so a host with no
//! screen installs only this.

// Route stdout/stderr through `sikemux_hostkit::{out, outln, errln}` so closed
// pipes never panic.
#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]

pub mod account;
pub mod cli_client;
pub mod headless;
pub mod plugins;
mod problems;
pub mod raster;
pub mod remote_mcp;
mod style;
pub mod update;

pub use plugins::provide_to_core;
pub use sikemux_hostkit::core_start;
pub use sikemux_hostkit::{
    cli_paths, crash_reports, environment, hang_reports, install_tls_crypto, login_item,
    panic_reports,
};

pub use sikemux_buildinfo::{identity as build_identity, COMMIT as BUILD_COMMIT};
