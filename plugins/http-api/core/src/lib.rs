//! What the http-api plugin decides, apart from the host's API.
//!
//! Other programs send messages through the accounts linked in Parlo. The
//! host has the listener, the token and the checks of `Host` and `Origin`, and
//! the line each account sends in, with its pace. Here are the routes, what a
//! request may say, the keys that make a repeated one harmless, and the jobs:
//! a [`Job`] is a record that names a send of the host's by its own id, and
//! its state is read from that send.
//!
//! [`Plugin`] takes the deliveries and the answers of the host, and gives back
//! the calls to make, so a test can end it between any two.
//!
//! Names follow `src/http_api.rs` of the branch; see `PARITY.md`.

mod answer;
mod form;
mod host;
mod job;
mod multipart;
mod plugin;
mod tasks;

pub use answer::SWAGGER;
pub use form::Kind;
pub use host::{HostCall, Output, Reply};
pub use job::{Failure, Job, State};
pub use plugin::{Env, Plugin};
