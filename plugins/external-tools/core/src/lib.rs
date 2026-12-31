//! What the external-tools plugin decides, apart from the host's API.
//!
//! Ported from the branch named in `PARITY.md`, with its names, so that a
//! change there is easy to bring here. Nothing here logs a text, an address, a
//! name of a person or a number, and no `Debug` shows one.
//!
//! [`Plugin`] takes each delivery and hands out the calls to make; see
//! [`Output`].

use std::hash::{BuildHasher, RandomState};

/// A `Debug` that names the type alone.
macro_rules! redacted {
    ($($type:ident),+ $(,)?) => {$(
        impl std::fmt::Debug for $type {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($type)).finish_non_exhaustive()
            }
        }
    )+};
}

pub mod external_tools;
mod host;
mod plugin;
mod tasks;
pub mod texts;
pub mod tool_mentions;
pub mod transcript;
mod ui;

pub use host::{HostCall, NO_COPY, Output};
pub use plugin::Plugin;

/// A number nobody outside this process can guess: the keys behind it come
/// from the system's random source.
fn random() -> u64 {
    RandomState::new().hash_one(0u8)
}
