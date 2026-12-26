//! What an app and the `sikemux` command both do around the core without linking it: starting
//! it and keeping it on their build, the login item, the CLI's paths, and the crash, panic and
//! hang reports.

// Route stdout/stderr through `crate::stdio` (`out!`, `outln!`, `errln!`) so
// closed pipes never panic.
#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]

pub mod cli_paths;
pub mod core_start;
pub mod crash_reports;
mod crash_stacks;
pub mod environment;
pub mod hang_reports;
pub mod login_item;
pub mod opened;
pub mod panic_reports;
pub mod stdio;

// reqwest is built without a TLS crypto backend of its own, so every HTTP
// client in the app, the core and their plugins uses the one installed here.
pub fn install_tls_crypto() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}
