//! What the scam-shield plugin decides, apart from Parlo's API: whether a
//! message has the signs of a scam, and what the user sees of them.
//!
//! [`signs::read`] and [`signs::judge`] are the rules. [`Plugin`] asks the host
//! for what they need and draws the answer.

mod amounts;
mod brands;
mod excuses;
mod host;
pub mod links;
pub mod names;
mod pix;
mod plugin;
pub mod signs;
mod turns;
mod view;
mod words;

pub use host::{Host, HostCall};
pub use plugin::Plugin;
