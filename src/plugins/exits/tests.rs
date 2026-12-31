use std::collections::HashMap;
use std::sync::Mutex;

use rusqlite::Connection;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::list;
use super::secrets::{Entry, Keyring, Locked, save};
use crate::plugins::manifest::{Setting, tests::with};

mod files;
mod lists;
mod programs;
mod requests;

const PLUGIN: &str = "parlo.external-tools";

/// As the specification has it, 2.5.
const TOOLS: &str = r#"
[[capabilities]]
kind = "net:http"
user-origins = true

[[settings]]
key = "tools"
type = "list@1"
label = "Tools"
max = 3
fields = [
  { key = "kind", type = "enum@1", label = "Kind", choices = [{ value = "webhook", label = "Webhook" }, { value = "orca", label = "Orca bot" }], default = "webhook" },
  { key = "name", type = "string", label = "Name" },
  { key = "url", type = "secret@1", format = "url", label = "Address", shown-when = { field = "kind", is = "webhook" } },
  { key = "bot", type = "string", label = "Bot's name", shown-when = { field = "kind", is = "orca" } },
  { key = "answer", type = "bool", label = "Answer", default = true },
  { key = "limit", type = "integer@1", label = "Automatic answers per chat per hour", min = 0, max = 100, default = 10 },
]

[[settings]]
key = "allowed"
type = "choices@1"
from = "tools"
scope = "chat"
label = "Allow tool mentions"
empty = "No external tools. Add one in Settings."
unusable = { field = "answer", is = false, text = "cannot answer" }

[[settings]]
key = "status-page"
type = "secret@1"
format = "url"
label = "Status page"
"#;

fn settings() -> Vec<Setting> {
    with(TOOLS).unwrap().settings
}

/// A database with what these tests use of the host's own tables.
fn database() -> Connection {
    let connection = Connection::open_in_memory().unwrap();
    connection
        .execute_batch(
            "CREATE TABLE plugin_settings (
                seq INTEGER PRIMARY KEY, plugin TEXT NOT NULL, key TEXT NOT NULL,
                chat TEXT NOT NULL, value TEXT NOT NULL, UNIQUE (chat, plugin, key))",
        )
        .unwrap();
    connection
}

fn keep(connection: &Connection, key: &str, chat: &str, value: &Value) {
    connection
        .execute(
            "INSERT INTO plugin_settings (plugin, key, chat, value) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT DO UPDATE SET value = excluded.value",
            [PLUGIN, key, chat, &value.to_string()],
        )
        .unwrap();
}

/// A keyring in memory, that can be locked, and that can kill Parlo right
/// before or after a change.
#[derive(Default)]
struct Ring {
    kept: Mutex<HashMap<String, Vec<u8>>>,
    locked: Mutex<bool>,
    /// Points left before the kill: one before each change and one after.
    fuse: Mutex<Option<usize>>,
}

impl Ring {
    fn point(&self) {
        let mut fuse = self.fuse.lock().unwrap();
        match &mut *fuse {
            Some(0) => {
                drop(fuse);
                std::panic::resume_unwind(Box::new("killed"));
            }
            Some(left) => *left -= 1,
            None => {}
        }
    }

    fn lock(&self, locked: bool) {
        *self.locked.lock().unwrap() = locked;
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = self.kept.lock().unwrap().keys().cloned().collect();
        names.sort();
        names
    }

    fn open(&self) -> Result<(), Locked> {
        (!*self.locked.lock().unwrap()).then_some(()).ok_or(Locked)
    }
}

impl Keyring for Ring {
    fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Locked> {
        self.open()?;
        Ok(self
            .kept
            .lock()
            .unwrap()
            .get(entry)
            .cloned()
            .map(Zeroizing::new))
    }

    fn set(&self, entry: &str, secret: &[u8]) -> Result<(), Locked> {
        self.open()?;
        self.point();
        self.kept
            .lock()
            .unwrap()
            .insert(entry.to_owned(), secret.to_vec());
        self.point();
        Ok(())
    }

    fn delete(&self, entry: &str) -> Result<(), Locked> {
        self.open()?;
        self.point();
        self.kept.lock().unwrap().remove(entry);
        self.point();
        Ok(())
    }
}

/// A list with one webhook whose address is saved: the list and its item.
fn webhook(app: &Connection, ring: &Ring, name: &str, address: &str) -> (Value, String) {
    let tools = &settings()[0];
    let mut list = json!([]);
    let id = list::add(tools, &mut list).unwrap();
    list::set(tools, &mut list, &id, "name", name.into()).unwrap();
    keep(app, "tools", "", &list);
    save(
        app,
        ring,
        &Entry::of_item(PLUGIN, "tools", &id, "url"),
        address,
        false,
    )
    .unwrap();
    (list, id)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}
