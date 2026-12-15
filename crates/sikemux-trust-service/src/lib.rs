//! The Windows service that starts each signed-in person's core at High integrity and applies
//! signed updates on its behalf. Nothing here exists on other systems.

#[cfg(windows)]
mod pipe;
#[cfg(windows)]
pub mod service;
#[cfg(any(windows, test))]
mod staging;
#[cfg(windows)]
mod update;
