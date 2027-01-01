//! The ways out of this computer a plugin has beside a provider: a request to
//! an address the user typed (`http.fetch`), a program the user approved
//! (`process.run`), and a file left for that program (`process.file`). Drafts
//! D5 of `docs/PLUGINS.md` and 2.5 and 2.6 of `docs/specs/phase-5-6.md`.
//!
//! Who may call is `authorize`'s to say, before anything here. What this adds:
//!
//! - A plugin names a setting, never an address or a path. The address is what
//!   the user typed in it, and it is checked again at every request, together
//!   with where its name leads.
//! - An address is a secret: the plugin, an error and the log see none of it.
//! - A program runs only as the user saw it: same path, same contents.
//! - What the host writes on disk or in the keyring has a row that is written
//!   before it and removed after it, so a kill between any two steps leaves
//!   nothing that [`secrets::sweep`] or [`handed::sweep`] does not find.
//!
//! Nothing here calls Parlo. The keyring, the proxy and the blobs come through
//! narrow ports, and databases as connections with no transaction open.

pub mod address;
pub mod choices;
pub mod folders;
pub mod handed;
pub mod list;
pub mod process;
pub mod program;
pub mod secrets;
#[cfg(test)]
mod tests;
pub mod web;

use super::types::{Error, code};

/// An error of a database, without SQLite's own text: it may quote what is
/// stored.
fn stored(error: rusqlite::Error) -> Error {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    match error.sqlite_error_code() {
        Some(DatabaseBusy | DatabaseLocked) => {
            Error::new(code::UNAVAILABLE, "the plugin data is busy").retryable()
        }
        _ => Error::new(code::FAILED, "the plugin data could not be read or written"),
    }
}

/// `N` random bytes, in hexadecimal.
pub(in crate::plugins) fn random<const N: usize>() -> Result<String, Error> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)
        .map_err(|_| Error::new(code::FAILED, "the system gave no random number"))?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(2 * bytes.len()), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}
