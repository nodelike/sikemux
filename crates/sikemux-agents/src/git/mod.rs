//! `sikemux-git`, plus one-shot agent invocations.

pub use sikemux_git::*;

pub(crate) mod ai_provider;

pub use ai_provider::claude_bare_once;
