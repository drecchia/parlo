//! What the plugin asks of Parlo. The component makes the calls; the tests
//! stand in for them.

use parlo_plugin_types::{
    Account, CompareAndSet, Error, Fetch, Fetched, Op, Open, Page, Query, RecordRef, Schedule,
    SetTree, SettingRef, Toast,
};
use serde_json::Value;

/// One request and how long it took, in milliseconds.
pub struct Answer {
    pub result: Result<Fetched, Error>,
    pub took_ms: u64,
}

#[allow(
    async_fn_in_trait,
    reason = "a plugin runs in one thread, and only this workspace implements it"
)]
pub trait Host {
    /// Unix milliseconds.
    fn now(&self) -> i64;
    async fn fetch(&self, request: &Fetch) -> Answer;
    async fn accounts(&self) -> Result<Vec<Account>, Error>;
    /// The language of Parlo's window.
    async fn locale(&self) -> Result<String, Error>;
    async fn get(&self, at: &RecordRef) -> Result<Option<Value>, Error>;
    async fn list(&self, query: &Query) -> Result<Page, Error>;
    async fn batch(&self, ops: Vec<Op>) -> Result<(), Error>;
    async fn setting(&self, setting: &SettingRef) -> Result<Option<Value>, Error>;
    async fn schedule(&self, schedule: &Schedule) -> Result<(), Error>;
    async fn set_tree(&self, tree: &SetTree) -> Result<(), Error>;
    async fn open(&self, dialog: &Open) -> Result<(), Error>;
    async fn toast(&self, toast: &Toast) -> Result<(), Error>;
    async fn compose(&self, text: &CompareAndSet) -> Result<(), Error>;
}
