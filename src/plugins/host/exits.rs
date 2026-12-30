//! What the exits need of the host: the keyring, the lists the user makes, the
//! programs the user allows, and the files handed to one.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::super::condition::{effective, overridden};
use super::super::data;
use super::super::data::blobs::BYTES_KEPT;
use super::super::exits::folders::Root;
use super::super::exits::handed::{self, Source};
use super::super::exits::program::{self, Found, No, Surroundings, Why};
use super::super::exits::secrets::{self, Entry, Keyring, Locked};
use super::super::exits::{choices, list, process};
use super::super::manifest::commands::Command;
use super::super::manifest::{Setting, SettingScope, SettingType, is_safe_id};
use super::super::outbox::{Cause, DAY};
use super::super::types::{
    ChatRef, Copied, Error, Fetch, Fetched, Ran, Run, Secret, SecretState, code,
};
use super::files::Files;
use super::{Link, Live, News, Shared, gate, lock, read, unavailable, write};
use crate::llm_providers::keys;
use crate::markup::Mention;
use crate::model::Message;
use crate::ui::conversation::message_copy_row;

/// The system's keyring, or the memory of a test and the demo.
struct System;

impl Keyring for System {
    fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Locked> {
        keys::get_named(entry).map_err(|_| Locked)
    }

    fn set(&self, entry: &str, secret: &[u8]) -> Result<(), Locked> {
        keys::set_named(entry, secret).map_err(|_| Locked)
    }

    fn delete(&self, entry: &str) -> Result<(), Locked> {
        keys::delete_named(entry).map_err(|_| Locked)
    }
}

/// What a story keeps in its place, so that it leaves nothing behind.
#[derive(Default)]
pub(crate) struct Memory(Mutex<HashMap<String, Zeroizing<Vec<u8>>>>);

impl Keyring for Memory {
    fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Locked> {
        Ok(lock(&self.0).get(entry).cloned())
    }

    fn set(&self, entry: &str, secret: &[u8]) -> Result<(), Locked> {
        lock(&self.0).insert(entry.to_owned(), Zeroizing::new(secret.to_vec()));
        Ok(())
    }

    fn delete(&self, entry: &str) -> Result<(), Locked> {
        lock(&self.0).remove(entry);
        Ok(())
    }
}

/// Answers in place of the network and of programs, for `parlo plugin test`.
pub(crate) trait Elsewhere: Send + Sync {
    /// `url` is what the user typed.
    fn fetch(&self, url: &str, asked: Fetch) -> Result<Fetched, Error>;
    fn run(&self, asked: Run) -> Result<Ran, Error>;
    /// Of the environment, which is a story's own.
    fn variable(&self, name: &str) -> Option<String>;
}

/// What the page shows of an address, which never leaves the keyring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shown {
    Reading,
    Known(SecretState),
    /// It was not saved, or not removed. For the user.
    Failed(&'static str),
}

/// A program of a plugin's, for its page.
#[derive(Clone)]
pub(crate) struct Program {
    pub command: String,
    pub found: Result<Found, No>,
    /// What the user is asked; none once it is allowed as it is.
    pub why: Option<Why>,
}

pub(super) struct Exits {
    keyring: std::sync::RwLock<Arc<dyn Keyring>>,
    secrets: Mutex<HashMap<Entry, Shown>>,
    programs: Mutex<HashMap<String, Vec<Program>>>,
    pub(super) elsewhere: Mutex<Option<Arc<dyn Elsewhere>>>,
    /// The folder every setting of that type is, in a story.
    pub(super) folder: Mutex<Option<PathBuf>>,
    /// Folders a plugin could write to.
    pub(super) own: std::sync::RwLock<Vec<PathBuf>>,
}

impl Default for Exits {
    fn default() -> Self {
        Self {
            keyring: std::sync::RwLock::new(Arc::new(System)),
            secrets: Mutex::default(),
            programs: Mutex::default(),
            elsewhere: Mutex::default(),
            folder: Mutex::default(),
            own: std::sync::RwLock::default(),
        }
    }
}

impl Shared {
    pub(in crate::plugins) fn keyring(&self) -> Arc<dyn Keyring> {
        Arc::clone(&read(&self.exits.keyring))
    }

    #[cfg(test)]
    pub(crate) fn set_keyring(&self, keyring: Arc<dyn Keyring>) {
        *write(&self.exits.keyring) = keyring;
    }

    /// Has nothing reach the network, a program or the keyring.
    pub(crate) fn stay_inside(&self, elsewhere: Arc<dyn Elsewhere>) {
        *write(&self.exits.keyring) = Arc::new(Memory::default());
        *lock(&self.exits.elsewhere) = Some(elsewhere);
    }

    /// A variable of the environment, for a plugin that may read it.
    pub(super) fn variable(&self, name: &str) -> Option<std::ffi::OsString> {
        let elsewhere = lock(&self.exits.elsewhere).clone();
        match elsewhere {
            Some(elsewhere) => elsewhere.variable(name).map(Into::into),
            None => std::env::var_os(name),
        }
    }

    /// Where Parlo keeps what is its own, and runs no program from.
    pub(crate) fn set_own_folders(&self, folders: Vec<PathBuf>) {
        *write(&self.exits.own) = folders;
    }

    /// Has every setting of type `folder` be this one.
    pub(crate) fn set_story_folder(&self, folder: PathBuf) {
        *lock(&self.exits.folder) = Some(folder);
    }

    /// Where what plugins make of bytes is, until something takes it.
    pub(super) fn made_folder(&self) -> PathBuf {
        self.folder.join("made")
    }

    /// Where the texts for a program wait while it runs.
    pub(super) fn commands_folder(&self) -> PathBuf {
        self.folder.join("commands")
    }

    /// What is known of an address. One nobody asked about is read, on a
    /// thread of its own, since the keyring can wait for the user.
    pub(crate) fn secret(self: &Arc<Self>, entry: &Entry) -> Shown {
        let mut known = lock(&self.exits.secrets);
        if let Some(shown) = known.get(entry) {
            return *shown;
        }
        known.insert(entry.clone(), Shown::Reading);
        drop(known);
        let (shared, of) = (Arc::clone(self), entry.clone());
        let reading = std::thread::Builder::new()
            .name("parlo-plugin-keyring".into())
            .spawn(move || {
                let state = secrets::state(&*shared.keyring(), &of);
                // What was saved meanwhile is newer.
                if let Some(shown) = lock(&shared.exits.secrets).get_mut(&of)
                    && *shown == Shown::Reading
                {
                    *shown = Shown::Known(state);
                }
                shared.waker.wake();
            });
        if let Err(error) = reading {
            log::warn!("no thread for the keyring: {error}");
        }
        Shown::Reading
    }

    fn show_secret(&self, entry: &Entry, shown: Shown) {
        lock(&self.exits.secrets).insert(entry.clone(), shown);
        self.waker.wake();
    }

    /// Saves the address the user typed, or removes it with none.
    pub(crate) fn save_secret(&self, entry: Entry, typed: Option<Zeroizing<String>>) {
        self.show_secret(&entry, Shown::Reading);
        self.files
            .run(move |files| files.save_secret(&entry, typed.as_deref().map(String::as_str)));
    }

    /// The programs of a plugin that were looked for.
    pub(crate) fn programs(&self, plugin: &str) -> Option<Vec<Program>> {
        lock(&self.exits.programs).get(plugin).cloned()
    }

    /// The items of a list as they are saved.
    pub(crate) fn list_of(&self, live: &Live, key: &str) -> Value {
        read(&self.saved)
            .get(&(live.id.clone(), key.to_owned()))
            .cloned()
            .unwrap_or_default()
    }

    /// Whether all that decides this setting was read.
    pub(super) fn knows(&self, live: &Live, setting: &Setting, chat: Option<&ChatRef>) -> bool {
        let of_app = |key: &str| {
            let at = (live.id.clone(), key.to_owned());
            !read(&self.gaps).has(&at)
        };
        let of_chat = || {
            chat.is_none_or(|chat| {
                let at = (live.id.clone(), setting.key.clone(), chat.chat.clone());
                let link = self.link(&chat.account);
                link.is_none_or(|link| !read(&link.gaps).has(&at))
            })
        };
        let itself = match setting.scope {
            SettingScope::App => of_app(&setting.key),
            SettingScope::Chat => of_chat(),
            SettingScope::AppOverChat => {
                let at = (live.id.clone(), setting.key.clone());
                let decides = || overridden(setting, read(&self.saved).get(&at));
                of_app(&setting.key) && (decides() || of_chat())
            }
        };
        // What is ticked is of a list.
        itself && setting.from.as_deref().is_none_or(of_app)
    }

    /// A plugin that heard "nothing is set" when the truth is not known would
    /// act on it. `write`: it wants to save a value, which only one nobody has
    /// seen is in the way of: in place of a damaged one it is welcome.
    pub(super) fn has_setting(
        &self,
        live: &Live,
        setting: &Setting,
        chat: Option<&ChatRef>,
        write: bool,
    ) -> Result<(), Error> {
        let link = chat.and_then(|chat| self.link(&chat.account));
        let known = match (write, chat, &link) {
            (false, ..) => self.knows(live, setting, chat),
            (true, Some(chat), Some(link)) => {
                let at = (live.id.clone(), setting.key.clone(), chat.chat.clone());
                !read(&link.gaps).is_lost(&at)
            }
            (true, ..) => {
                let at = (live.id.clone(), setting.key.clone());
                !read(&self.gaps).is_lost(&at)
            }
        };
        if known {
            return Ok(());
        }
        if self.are_settings_lost() {
            lock(&self.untold).insert(live.id.clone());
            self.read_again(link.as_deref());
        }
        Err(unavailable("the setting could not be read"))
    }

    /// Has the settings of the app, and of an account, read again when the
    /// database did not answer.
    pub(super) fn read_again(&self, link: Option<&Link>) {
        if write(&self.gaps).queue() {
            self.files().run(|files| {
                if let Some(shared) = files.shared.upgrade() {
                    write(&shared.gaps).reads();
                }
                files.read_app_settings();
            });
        }
        if let Some(link) = link
            && write(&link.gaps).queue()
        {
            link.send(gate::Op::Adopt);
        }
    }

    /// Says which values did not read, and nothing of what they hold or of whose
    /// chat they are.
    pub(super) fn tell_damaged(&self, of: impl Iterator<Item = (String, String)>) {
        for (plugin, key) in of.collect::<std::collections::BTreeSet<_>>() {
            let text = format!("A saved value of the setting {key:?} is damaged. Set it again.");
            log::warn!("{plugin}: {text}");
            if is_safe_id(&plugin) {
                self.log(&plugin, "parlo", &text);
            }
        }
    }

    /// Whether a database has to answer first. Of an account whose chats are
    /// not known, no plugin can ask for anything.
    fn are_settings_lost(&self) -> bool {
        let links = read(&self.links);
        let mut ready = links.values().filter(|link| link.is_ready());
        read(&self.gaps).is_all() || ready.any(|link| read(&link.gaps).is_all())
    }

    /// Says why a list, or what is ticked of it, was left as it is.
    pub(super) fn tell_unread(&self) {
        self.tell(News::Notice {
            source: "The saved list could not be read, so nothing was changed. Try again later.",
            args: Vec::new(),
            bad: true,
        });
    }

    /// A database answers again, or a plugin gave up its `ready`: one that was
    /// refused a setting meanwhile tries once more.
    pub(super) fn settings_are_back(&self) {
        if self.are_settings_lost() {
            return;
        }
        let untold = lock(&self.untold).clone();
        for plugin in untold {
            let status = self.engine.status(&plugin);
            if status.is_some_and(|status| status.ready_given_up) {
                lock(&self.untold).remove(&plugin);
                self.engine.ready_if_given_up(&plugin);
            }
        }
    }

    /// What `store.setting` answers. For a list and an address, the keyring is
    /// asked, which can take as long as the user does.
    pub(super) fn value_for(
        &self,
        live: &Live,
        setting: &Setting,
        chat: Option<&ChatRef>,
    ) -> Value {
        let mut state = |entry: &Entry| secrets::state(&*self.keyring(), entry);
        if setting.kind == SettingType::Folder {
            let roots = self.roots(live, setting);
            return json!(roots.iter().map(Root::told).collect::<Vec<_>>());
        }
        if setting.kind == SettingType::Secret {
            let secret = state(&Entry::of_setting(&live.id, &setting.key));
            return json!(Secret { secret });
        }
        let value = self.with_saved(live, chat, |saved| {
            effective(setting, saved(&setting.key)).cloned()
        });
        let value = value.unwrap_or_default();
        match (setting.kind, &setting.from) {
            (SettingType::List, _) => list::view(setting, &live.id, &value, &mut state),
            (SettingType::Choices, Some(from)) => {
                json!(choices::view(&value, &self.list_of(live, from)))
            }
            _ => value,
        }
    }
}

/// Whether answering what it is set to can wait for the keyring.
pub(super) fn waits(setting: &Setting) -> bool {
    matches!(
        setting.kind,
        SettingType::List | SettingType::Secret | SettingType::Folder
    )
}

impl Files {
    /// After the app's database opened, or a list changed: what is of an item
    /// that is gone goes.
    pub(super) fn sweep_secrets(&mut self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let Ok(Some(app)) = self.app(false) else {
            return;
        };
        match secrets::sweep(app, &*shared.keyring()) {
            Ok(0) => {}
            Ok(left) => log::warn!("the keyring kept {left} addresses of removed items"),
            Err(error) => log::warn!("could not look for addresses of removed items: {error}"),
        }
    }

    pub(super) fn sweep_exits(&mut self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        process::sweep(&shared.commands_folder());
        // No instance that made one is left.
        let _ = std::fs::remove_dir_all(shared.made_folder());
        self.sweep_secrets();
        self.sweep_handed();
    }

    /// The same once a day, for a Parlo that stays open.
    pub(super) fn look_at_handed(&mut self) {
        let now = self.shared.upgrade().map(|shared| shared.now_ms());
        if now.is_some_and(|now| now - self.looked >= handed::LOOK) {
            self.sweep_handed();
        }
    }

    /// Removes the files of the app handed to programs that are past their
    /// time.
    pub(super) fn sweep_handed(&mut self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        self.looked = shared.now_ms();
        if let Ok(Some(app)) = self.app(false) {
            let folder = shared.folder.join("app-handed");
            if let Err(error) = handed::sweep(app, &folder, shared.now_ms()) {
                log::warn!("could not look through the files given to programs: {error}");
            }
        }
    }

    /// A list was saved.
    pub(super) fn list_changed(&mut self, plugin: &str) {
        self.sweep_secrets();
        if let Some(shared) = self.shared.upgrade() {
            for link in read(&shared.links).values() {
                link.send(gate::Op::Tidy {
                    plugin: plugin.to_owned(),
                });
            }
        }
    }

    fn save_secret(&mut self, entry: &Entry, typed: Option<&str>) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let Some(live) = shared.live(&entry.plugin) else {
            return;
        };
        let lan = live.grant().consent.lan;
        let keyring = shared.keyring();
        let done = match self.writable() {
            Err(_) => Err(secrets::SAVE_FAILED),
            Ok(app) => match typed {
                Some(typed) => secrets::save(app, &*keyring, entry, typed, lan),
                None => secrets::clear(app, &*keyring, entry),
            },
        };
        let shown = match done {
            Ok(()) if typed.is_some() => Shown::Known(SecretState::Set),
            Ok(()) => Shown::Known(SecretState::NotSet),
            Err(why) => Shown::Failed(why),
        };
        shared.show_secret(entry, shown);
        if done.is_ok() {
            let item = Some(entry.item.clone()).filter(|item| !item.is_empty());
            shared.tell_changed(&entry.plugin, &entry.setting, None, item);
        }
    }

    /// Saves an address before the plugin runs, for a story.
    pub(crate) fn preset_secret(&mut self, entry: &Entry, typed: &str) -> Result<(), &'static str> {
        let shared = self.shared.upgrade().ok_or(secrets::SAVE_FAILED)?;
        let keyring = shared.keyring();
        let app = self.writable().map_err(|_| secrets::SAVE_FAILED)?;
        // Nobody granted anything yet. Each request looks at that again.
        secrets::save(app, &*keyring, entry, typed, true)
    }

    /// Whether everything a removed plugin had to reach out with is gone.
    pub(super) fn forget_exits(&mut self, plugin: &str) -> bool {
        let Some(shared) = self.shared.upgrade() else {
            return false;
        };
        lock(&shared.exits.secrets).retain(|entry, _| entry.plugin != plugin);
        lock(&shared.exits.programs).remove(plugin);
        shared.set_mentions(plugin, None);
        let gone = match self.app(false) {
            Ok(Some(app)) => {
                matches!(
                    secrets::forget_plugin(app, &*shared.keyring(), plugin),
                    Ok(0)
                ) & program::forget_plugin(app, plugin).is_ok()
                    & handed::forget_plugin(app, plugin).is_ok()
            }
            Ok(None) => true,
            Err(_) => false,
        };
        self.sweep_handed();
        gone
    }

    /// Looks for the plugin's programs again, for its page.
    pub(crate) fn look_for_programs(&mut self, plugin: &str) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let Some(live) = shared.live(plugin) else {
            return;
        };
        let commands = live.grant().consent.commands.clone();
        let programs: Vec<Program> = commands
            .iter()
            .map(|command| self.standing(&shared, plugin, command))
            .collect();
        lock(&shared.exits.programs).insert(plugin.to_owned(), programs);
        shared.waker.wake();
    }

    fn standing(&mut self, shared: &Shared, plugin: &str, command: &Command) -> Program {
        let mut found = find(shared, command);
        let why = match &mut found {
            Ok(found) => match self.writable() {
                Ok(app) => {
                    program::standing(app, plugin, &command.name, found).unwrap_or(Some(Why::New))
                }
                Err(_) => Some(Why::New),
            },
            Err(_) => None,
        };
        Program {
            command: command.name.clone(),
            found,
            why,
        }
    }

    /// The user allows the program that was shown.
    pub(crate) fn allow_program(&mut self, plugin: &str, command: &str, mut found: Found) {
        let allowed = self
            .writable()
            .and_then(|app| program::approve(app, plugin, command, &mut found));
        if let Err(error) = allowed {
            log::warn!("could not keep that a program is allowed: {error}");
            self.failed(&"Could not save the setting");
        }
        self.look_for_programs(plugin);
    }

    /// The program of a command that may run now.
    pub(super) fn program(&mut self, plugin: &str, command: &Command) -> Result<Found, Error> {
        let shared = self
            .shared
            .upgrade()
            .ok_or_else(|| super::unavailable("Parlo is closing"))?;
        let mut found = find(&shared, command)?;
        let app = self.writable()?;
        if let Some(why) = program::standing(app, plugin, &command.name, &mut found)? {
            // Its page says so, and asks.
            self.look_for_programs(plugin);
            return Err(program::not_approved(why));
        }
        Ok(found)
    }

    /// Hands over a file that is of no chat.
    pub(super) fn hand(
        &mut self,
        plugin: &str,
        path: PathBuf,
        name: &str,
    ) -> Result<PathBuf, Error> {
        let shared = self
            .shared
            .upgrade()
            .ok_or_else(|| super::unavailable("Parlo is closing"))?;
        let folder = shared.folder.join("app-handed");
        let source = Source {
            path: &path,
            chat: "",
        };
        hand(&shared, self.writable()?, &folder, plugin, source, name)
    }
}

fn find(shared: &Shared, command: &Command) -> Result<Found, No> {
    let mut own = read(&shared.exits.own).clone();
    own.push(shared.folder.clone());
    // Where a plugin can put a file of its own making.
    for live in shared.all_live() {
        let (roots, _) = shared.folders_of(&live);
        let writable = roots.into_iter().filter(|root| root.writable);
        own.extend(writable.map(|root| root.path));
    }
    let around = Surroundings {
        variable: &|name| std::env::var_os(name),
        writable: &own,
    };
    program::find(command, around)
}

/// Hands a file over within what the plugin may still keep.
pub(super) fn hand(
    shared: &Shared,
    connection: &Connection,
    folder: &std::path::Path,
    plugin: &str,
    source: Source<'_>,
    name: &str,
) -> Result<PathBuf, Error> {
    let now = shared.now_ms();
    handed::sweep(connection, folder, now)?;
    let kept = u64::try_from(shared.kept_by(plugin)).unwrap_or_default();
    let room = BYTES_KEPT.unsigned_abs();
    let room = room.saturating_sub(kept + handed::held(connection, plugin)?);
    handed::hand(connection, folder, plugin, source, name, room, now)
}

impl gate::On {
    /// Removes the marks of items that left their list, and answers the
    /// settings and chats that changed. What is in memory is read again after.
    pub(super) fn tidy_choices(
        &self,
        connection: &Connection,
        plugin: Option<&str>,
    ) -> Vec<(String, String, String)> {
        let mut changed = Vec::new();
        // Nor has an account where no plugin stored anything yet any marks.
        if read(&self.shared.gaps).is_all() || !matches!(data::ready(connection), Ok(true)) {
            return changed;
        }
        for live in self.shared.all_live() {
            if plugin.is_some_and(|plugin| live.id != plugin) {
                continue;
            }
            for setting in &live.manifest.settings {
                let Some(from) = &setting.from else { continue };
                // None of them left is not the same as not known.
                if read(&self.shared.gaps).has(&(live.id.clone(), from.clone())) {
                    continue;
                }
                let mut items = self.shared.list_of(&live, from);
                if items.is_null() {
                    items = json!([]);
                }
                match choices::tidy(connection, &live.id, &setting.key, &items) {
                    Ok(chats) => changed.extend(
                        chats
                            .into_iter()
                            .map(|chat| (live.id.clone(), setting.key.clone(), chat)),
                    ),
                    Err(error) => {
                        log::warn!("could not remove the marks of removed items: {error}");
                    }
                }
            }
        }
        changed
    }

    /// Ticks an item in a chat, or unticks it; without one, all of them are
    /// unticked. What to save, unless it is no such setting, or what is there
    /// is not known and would be lost.
    pub(super) fn marked(
        &self,
        plugin: &str,
        key: &str,
        chat: &str,
        item: Option<&str>,
        on: bool,
    ) -> Option<Value> {
        let live = self.shared.live(plugin)?;
        let setting = live.manifest.settings.iter().find(|one| one.key == key)?;
        let from = setting.from.as_deref()?;
        let Some(item) = item else {
            return Some(Value::Null);
        };
        let list = (live.id.clone(), from.to_owned());
        let is_list_unknown = read(&self.shared.gaps).has(&list);
        if is_list_unknown || self.are_marks_lost(plugin, key, chat) {
            self.shared.read_again(None);
            self.shared.tell_unread();
            return None;
        }
        let at = ChatRef {
            account: self.account.clone(),
            chat: chat.to_owned(),
        };
        let marks = self.shared.with_saved(&live, Some(&at), |saved| {
            saved(key).chat.cloned().unwrap_or_default()
        });
        let items = self.shared.list_of(&live, from);
        let now = self.shared.now_ms();
        Some(choices::mark(&marks, &items, item, on, now).unwrap_or_default())
    }
}

/// Whether only the user fills it, so that a plugin cannot.
pub(super) fn is_the_users(setting: &Setting) -> bool {
    matches!(
        setting.kind,
        SettingType::List | SettingType::Secret | SettingType::Choices | SettingType::Folder
    )
}

/// Whether one of the plugin's settings is this list, of the app.
pub(super) fn is_list(live: &Live, key: &str) -> bool {
    live.manifest.settings.iter().any(|setting| {
        setting.key == key
            && setting.kind == SettingType::List
            && setting.scope == SettingScope::App
    })
}

/// What Ctrl+C copies of a message, in its parts.
pub(crate) fn copy_of(
    message: &Message,
    names_or: &dyn Fn(&str, Option<&str>) -> String,
    mention_names: &dyn Fn(&str) -> String,
) -> Copied {
    let mentions: Vec<Mention> = message
        .mentions
        .iter()
        .map(|mention| Mention {
            user: mention.user.clone(),
            name: mention_names(&mention.id),
        })
        .collect();
    let text = crate::plugins::content::text(&message.content).unwrap_or_default();
    let body = crate::markup::source(text, &mentions);
    let mut row = message_copy_row(message, body, Vec::new(), names_or, mention_names);
    // As a copy of whole messages does.
    if row.body.is_empty() && row.marker.is_none() {
        row.body = message.content.full_summary();
    }
    Copied {
        header: row.header,
        quote: row.quote,
        marker: row.marker,
        body: row.body,
        reactions: row.reactions,
    }
}

/// A text for a message box, and who hears whether it is there.
pub struct Compose {
    pub set: super::super::types::CompareAndSet,
    pub reply: tokio::sync::oneshot::Sender<Result<(), Error>>,
}

pub(crate) fn busy() -> Error {
    Error::new(code::BUSY, "the message box holds something else")
}

impl Shared {
    pub(super) fn compose(&self, compose: Compose) {
        self.tell(News::Compose(Box::new(compose)));
    }
}

impl Shared {
    /// Whether something may still leave for this cause: a confirmation ends
    /// with the app lock and with its day, a click a moment after it.
    pub(super) async fn may_start(&self, plugin: &str, cause: Option<&str>) -> Result<(), Error> {
        let over = || Error::new(code::CANCELLED, "what it was for is over");
        let Some(cause) = cause else {
            return Ok(());
        };
        match self.cause(plugin, cause) {
            Cause::Gesture(_) | Cause::Awaited => return Ok(()),
            Cause::Unanswered => {
                return Err(Error::new(
                    code::NEEDS_GESTURE,
                    "accept the confirmation first, by answering it",
                ));
            }
            Cause::Over => {}
        }
        let now = self.now_ms();
        let accounts = self.ready_accounts();
        let (plugin, cause) = (plugin.to_owned(), cause.to_owned());
        let until = self
            .files
            .ask(move |files| files.confirmed_until(&accounts, &plugin, &cause, now))
            .await?;
        let locked = self.app_locked.load(Ordering::Relaxed);
        let locked_at = self.locked_at.load(Ordering::Relaxed);
        match until {
            Some(until) if !locked && locked_at < until.saturating_sub(DAY) => Ok(()),
            _ => Err(over()),
        }
    }
}

/// A chat with items ticked, for the plugin's page.
pub(crate) struct MarkedChat {
    pub chat: ChatRef,
    pub name: String,
    pub locked: bool,
    pub items: Vec<String>,
}

impl Shared {
    /// The chats of every open account with something ticked, the one ticked
    /// first at the top.
    pub(crate) fn marked_chats(&self, live: &Live, setting: &Setting) -> Vec<MarkedChat> {
        let Some(from) = &setting.from else {
            return Vec::new();
        };
        let list = live.manifest.settings.iter().find(|one| one.key == *from);
        let items = self.list_of(live, from);
        let mut found = Vec::new();
        for (account, link) in &*read(&self.links) {
            for ((plugin, key, chat), marks) in &*read(&link.saved) {
                if *plugin != live.id || *key != setting.key {
                    continue;
                }
                let marks = choices::view(marks, &items);
                let Some(since) = marks.values().map(|mark| mark.since).min() else {
                    continue;
                };
                let names = list::items(&items)
                    .filter(|(id, _)| marks.contains_key(*id))
                    .filter_map(|(_, item)| Some(list::name(list?, item).to_owned()));
                found.push((
                    since,
                    MarkedChat {
                        name: link.name(chat),
                        // One that is not known counts as locked.
                        locked: link.chat(chat).is_none_or(|facts| facts.locked),
                        chat: ChatRef {
                            account: account.clone(),
                            chat: chat.clone(),
                        },
                        items: names.collect(),
                    },
                ));
            }
        }
        found.sort_by(|(a, one), (b, other)| {
            (a, &one.chat.account, &one.chat.chat).cmp(&(b, &other.chat.account, &other.chat.chat))
        });
        found.into_iter().map(|(_, chat)| chat).collect()
    }

    /// The user ticks an item for a chat, or unticks it; without one, all.
    pub(crate) fn mark(
        &self,
        live: &Live,
        setting: &Setting,
        chat: &ChatRef,
        item: Option<String>,
        on: bool,
    ) {
        if let Some(link) = self.link(&chat.account) {
            link.send(gate::Op::Mark {
                plugin: live.id.clone(),
                key: setting.key.clone(),
                chat: chat.chat.clone(),
                item,
                on,
            });
        }
    }
}
