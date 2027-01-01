//! What the status-check plugin decides, apart from Parlo's API: what an
//! answer means, when a service is down, and what the user reads of it.

pub mod health;
pub mod host;
pub mod plugin;
pub mod service;
pub mod texts;
pub mod view;

pub use host::Host;
pub use plugin::StatusCheck;
