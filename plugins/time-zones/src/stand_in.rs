//! Parlo, for the tests: its calls over maps in memory, at a moment and in a
//! time zone that a test picks. Stories can pick neither.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jiff::Timestamp;
use parlo_plugin::types::{
    Account, AccountState, ChatRef, Info, Node, Op, Owner, Record, Tree, UiKey,
};
use serde_json::{Value, json};

#[derive(Default)]
pub struct Parlo {
    pub now: Timestamp,
    pub home: String,
    /// The user's own id.
    pub me: Option<String>,
    pub settings: BTreeMap<String, Value>,
    pub records: Vec<Record>,
    pub bands: BTreeMap<String, Node>,
    pub due: Option<i64>,
}

thread_local! {
    static PARLO: RefCell<Parlo> = RefCell::default();
}

pub fn with<T>(f: impl FnOnce(&mut Parlo) -> T) -> T {
    PARLO.with_borrow_mut(f)
}

pub fn chat(number: &str) -> ChatRef {
    ChatRef {
        account: "a".to_owned(),
        chat: format!("{number}@s.whatsapp.net"),
    }
}

/// Nothing here waits, so one look at a future finishes it.
pub fn run<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(done) => done,
        Poll::Pending => panic!("it waits"),
    }
}

pub fn now() -> Timestamp {
    with(|parlo| parlo.now)
}

pub fn log(_: parlo_plugin::Level, _: &str) {}

pub async fn info() -> Result<Info, parlo_plugin::types::Error> {
    let mut info: Info = serde_json::from_value(json!({ "locale": "en" })).unwrap();
    info.time_zone = with(|parlo| parlo.home.clone());
    Ok(info)
}

pub mod chats {
    use super::*;
    use parlo_plugin::types::Error;

    pub async fn accounts() -> Result<Vec<Account>, Error> {
        Ok(vec![Account {
            account: "a".to_owned(),
            id: with(|parlo| parlo.me.clone()),
            name: String::new(),
            default: true,
            open: true,
            state: AccountState::Connected,
            reason: None,
        }])
    }
}

pub mod schedule {
    use super::*;
    use parlo_plugin::types::{Error, Schedule};

    pub async fn set(schedule: &Schedule) -> Result<(), Error> {
        with(|parlo| parlo.due = schedule.at);
        Ok(())
    }
}

pub mod store {
    use super::*;
    use parlo_plugin::types::{Error, Page, Query, RecordRef, SetSetting, SettingRef};
    use serde::de::DeserializeOwned;

    pub async fn get<T: DeserializeOwned>(at: &RecordRef) -> Result<Option<T>, Error> {
        let found = with(|parlo| parlo.records.iter().find(|r| r.at == *at).cloned());
        Ok(found.map(|record| serde_json::from_value(record.value).unwrap()))
    }

    pub async fn list(query: &Query) -> Result<Page, Error> {
        let mut records = with(|parlo| parlo.records.clone());
        records.retain(|record| record.at.key.starts_with(&query.prefix));
        Ok(Page {
            records,
            after: None,
        })
    }

    pub async fn batch(ops: Vec<Op>) -> Result<(), Error> {
        with(|parlo| {
            for op in ops {
                let (at, put) = match op {
                    Op::Put(record) => (record.at.clone(), Some(record)),
                    Op::Delete(at) => (at, None),
                };
                parlo.records.retain(|record| record.at != at);
                parlo.records.extend(put);
            }
        });
        Ok(())
    }

    pub async fn setting<T: DeserializeOwned>(of: &SettingRef) -> Result<Option<T>, Error> {
        let value = with(|parlo| parlo.settings.get(&of.key).cloned());
        Ok(value.map(|value| serde_json::from_value(value).unwrap()))
    }

    pub async fn set_setting(set: &SetSetting) -> Result<(), Error> {
        with(|parlo| parlo.settings.insert(set.key.clone(), set.value.clone()));
        Ok(())
    }
}

pub mod ui {
    use super::*;
    use parlo_plugin::types::{Error, Open, SetTree, Toast};

    pub async fn set(set: &SetTree) -> Result<(), Error> {
        if let (UiKey::Chat(chat), Some(Tree::Band(band))) = (&set.key, &set.tree) {
            with(|parlo| parlo.bands.insert(chat.chat.clone(), band.clone()));
        }
        Ok(())
    }

    pub async fn open(_: &Open) -> Result<(), Error> {
        Ok(())
    }

    pub async fn toast(_: &Toast) -> Result<(), Error> {
        Ok(())
    }
}

/// The records of a chat.
pub fn records_of(chat: &ChatRef) -> usize {
    let owner = Owner::Chat(chat.clone());
    with(|parlo| parlo.records.iter().filter(|r| r.at.owner == owner).count())
}
