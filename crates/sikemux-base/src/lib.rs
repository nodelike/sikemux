//! What the core shares with the crates beside it, so the browser, the simulator and
//! dictation build without the core itself.

pub mod cli;
pub mod cut;
pub mod download;
pub mod http;
mod markdown_page;
pub mod pages;
pub mod runtime;
pub mod text;
