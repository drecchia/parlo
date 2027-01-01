//! The typo fix plugin without its input and output: a text that is about to
//! leave goes to a model, and comes back with its typing mistakes fixed and
//! nothing else changed.
//!
//! A model cannot be trusted with "nothing else", so this crate sees to it:
//!
//! - [`mask`] hides what is not to be read nor touched before it asks;
//! - [`fix`] lays the answer over the text word by word. An answer that does
//!   anything but spell the same words is not used at all, and what it changed
//!   in words the user wants as they are is put back.
//!
//! Records it keeps, all of them gone with their chat:
//!
//! - `fix`, of a held send: what waits for the user, a [`Fix`];
//! - `waiting`, of a chat: the held send nothing goes ahead of;
//! - `fixed/<send>`, of a chat: the digests of a text that left fixed and of
//!   what it was before, until its message is stored. A few of those whose
//!   message never was are kept.

use std::future::Future;

use parlo_plugin_types::{
    ChatRequest, Completion, Error, Op, Page, Query, RecordRef, Resolve, SetSetting, SetTree,
    SettingRef, Ticket,
};
pub use serde_json::Value;

pub mod ask;
mod checks;
pub mod fix;
pub mod mask;
mod pairs;
mod plugin;
pub mod view;
pub mod words;

pub use fix::{Fix, Piece};
pub use plugin::Plugin;

/// Longer texts go as they are: a request for one is slow and costs a lot.
pub const MAX_CHARS: usize = 2000;

/// What the plugin asks of Parlo. The component makes the calls; the tests
/// answer them.
pub trait Host {
    fn setting(&self, setting: SettingRef) -> impl Future<Output = Result<Option<Value>, Error>>;
    fn set_setting(&self, setting: SetSetting) -> impl Future<Output = Result<(), Error>>;
    fn get(&self, at: RecordRef) -> impl Future<Output = Result<Option<Value>, Error>>;
    fn list(&self, query: Query) -> impl Future<Output = Result<Page, Error>>;
    fn batch(&self, ops: Vec<Op>) -> impl Future<Output = Result<(), Error>>;
    fn chat(&self, request: ChatRequest) -> impl Future<Output = Result<Completion, Error>>;
    fn status(&self, ticket: &str) -> impl Future<Output = Result<Ticket, Error>>;
    fn resolve(&self, resolve: Resolve) -> impl Future<Output = Result<(), Error>>;
    fn draw(&self, tree: SetTree) -> impl Future<Output = Result<(), Error>>;

    /// Outcomes and codes only: never a text, a word or a name.
    fn log(&self, line: &str);
}
