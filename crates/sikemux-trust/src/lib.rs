//! Host-signed single-use exact-call authorization and Windows trust primitives.
//!
//! On all platforms, [`exact_call`] binds human tool-approval grants cryptographically to the
//! exact `(agent_scope, server_registration_fingerprint, tool_name, tool_schema_digest,
//! canonical_args_digest)` tuple at the host boundary.
//!
//! On Windows, the remaining modules keep a High core's child processes on a Medium copy of
//! its token.

pub mod exact_call;

pub use exact_call::{
    canonical_json_bytes, canonical_json_digest, canonicalize_json,
    server_registration_fingerprint, ExactCallAuthError, ExactCallAuthGate, ExactCallBinding,
    ExactCallToken, DEFAULT_GRANT_TTL_MS,
};

#[cfg(windows)]
mod child;
#[cfg(windows)]
mod descriptor;
#[cfg(windows)]
mod library;
#[cfg(windows)]
mod spawn;
#[cfg(windows)]
mod token;
#[cfg(windows)]
mod window;

#[cfg(windows)]
pub use child::{child, Child};
#[cfg(windows)]
pub use descriptor::{wide, Descriptor};
#[cfg(windows)]
pub use library::{loaded_libraries, pin_library_search};
#[cfg(windows)]
pub use spawn::{person_environment, spawn, Spawned, Start};
#[cfg(windows)]
pub use token::{Integrity, Token};
#[cfg(windows)]
pub use window::{confirm, Prompt};
