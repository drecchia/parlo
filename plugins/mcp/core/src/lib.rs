//! What the MCP plugin decides, apart from the host's API: the protocol, its
//! sessions, and the tools.
//!
//! Ported from the branch named in `PARITY.md`. That one had the protocol from
//! `rmcp`, which needs Tokio's scheduler and cannot run in a component, so the
//! protocol is written out here; `tests/golden` holds what `rmcp` answered.
//!
//! Nothing here logs a text, a name, a number or a path.
//!
//! [`Plugin`] takes each delivery and hands out the calls to make; see
//! [`Output`].

mod answers;
mod contacts;
mod host;
mod http;
mod permissions;
mod phone;
mod plugin;
mod protocol;
mod reading;
mod rpc;
mod sending;
mod stdio;
mod tasks;
mod time;
mod tools;

pub use host::{HostCall, Output};
pub use plugin::Plugin;
