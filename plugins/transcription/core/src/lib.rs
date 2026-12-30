//! The remote transcription plugin without its input and output: voice
//! messages become text through the provider the user picked, on request and,
//! where switched on, as they arrive.
//!
//! A [`Plugin`] takes deliveries and the answers to its host calls, and gives
//! back [`Output`]s. `component/` makes the calls, several at once, and
//! returns each delivery's result.
//!
//! Records it keeps, each owned by its message unless said otherwise:
//!
//! - `transcript`: `{ text, provider, model }`, a finished transcription, shared
//!   as `parlo.transcript`;
//! - `job`: one asked for and not finished, so that a restarted instance goes
//!   on with it. A delivery is done once its job is recorded;
//! - `redraw`, of the app: after an update, the bands are being drawn again and
//!   the transcripts of before shared. `true`, or the accounts it still has to
//!   see (`plugin/redraw.rs`).
//!
//! While Parlo still has transcripts of when this was a part of it, each
//! `ready` files them the same way (`plugin/adopt.rs`).

mod host;
mod plugin;
mod text;
mod view;

pub use host::{HostCall, Output};
pub use plugin::Plugin;
