//! Plugins: WebAssembly components Parlo loads and gives a part of what it
//! knows. `docs/PLUGINS.md` has the design.

pub mod authorize;
pub(crate) mod card;
pub mod cli;
pub mod condition;
pub mod consent;
pub mod data;
#[cfg(any(test, feature = "demo"))]
pub(crate) mod demo;
pub mod engine;
#[cfg(test)]
mod fuzz;
pub mod host;
pub mod install;
pub mod legacy;
pub mod manifest;
pub mod outbox;
pub mod runtime;
pub mod source;
mod story;
pub mod text;
pub mod ui;
pub mod window;

pub use parlo_plugin_types as types;
