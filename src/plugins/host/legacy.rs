//! Joins an adoption ([`legacy`]) to the host: the files' thread starts it with
//! the plugin, each account's worker writes the settings of its chats, and the
//! plugin's own calls take the rest.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use rusqlite::Connection;
use serde_json::Value;

use super::super::legacy::app::{Access, Old};
use super::super::legacy::{Feature, Item};
use super::super::legacy::{archive, jobs};
use super::super::ui::Anchor;
use super::blobs::Blobs;
use super::{News, Shared, gate, lock, read};

/// A plugin that has something left to take over, in this run.
pub(super) struct Due {
    pub feature: &'static Feature,
    pub old: Old,
    /// The accounts whose chats have their settings.
    written: BTreeSet<String>,
    /// Those where nothing can be read in this run.
    refused: BTreeSet<String>,
    /// The items it was handed to the last row, by account.
    ended: BTreeSet<(String, &'static str)>,
    /// The accounts with rows it was not given.
    withheld: BTreeSet<String>,
    /// Those whose rows cannot be read in this run. The next start tries again.
    unread: BTreeSet<String>,
    /// The user wants none of what waited to be sent.
    drop_waiting: bool,
    /// The plugin filed everything in an earlier run. It is told again only if
    /// an account has more since.
    late: bool,
    /// What it may see of the chats, from the start of this adoption on.
    pub access: Access,
    given: Given,
}

/// The files that came with the last page. They are the plugin's until it asks
/// for the next one, by which time it filed them.
#[derive(Default)]
pub(super) struct Given {
    pub ids: Vec<String>,
    /// Pictures that were in the archive, written out for it.
    pub written: Vec<PathBuf>,
}

impl Given {
    pub fn take_back(self, blobs: &Blobs) {
        for id in &self.ids {
            blobs.take_back(id);
        }
        for file in &self.written {
            if let Err(error) = std::fs::remove_file(file) {
                log::warn!("a picture written for a plugin stays: {:?}", error.kind());
            }
        }
    }
}

/// How the names of [`Given::written`] begin, in the plugins' folder.
pub(super) const PICTURE: &str = "legacy-picture-";

/// By plugin.
pub(super) type Shelf = BTreeMap<String, Due>;

impl Shared {
    /// The plugin is about to start, with this to take over. The workers hear
    /// of it before anything the user sends once it is on.
    pub(super) fn legacy_due(
        &self,
        feature: &'static Feature,
        old: Old,
        access: Access,
        drop_waiting: bool,
        late: bool,
    ) {
        // Those of an adoption that Parlo's end cut short.
        for left in std::fs::read_dir(&self.folder)
            .into_iter()
            .flatten()
            .flatten()
        {
            if left.file_name().to_string_lossy().starts_with(PICTURE) {
                let _ = std::fs::remove_file(left.path());
            }
        }
        let due = Due {
            feature,
            old,
            written: BTreeSet::new(),
            refused: BTreeSet::new(),
            ended: BTreeSet::new(),
            withheld: BTreeSet::new(),
            unread: BTreeSet::new(),
            drop_waiting,
            late,
            access,
            given: Given::default(),
        };
        lock(&self.legacy).insert(feature.plugin.to_owned(), due);
        for link in read(&self.links).values() {
            link.send(gate::Op::Adopt);
        }
    }

    pub(super) fn legacy_over(&self, plugin: &str) {
        lock(&self.legacy).remove(plugin);
    }

    /// Whether the account's chats still lack settings the plugin takes over:
    /// they come with the worker, or could not be written.
    pub(super) fn is_adopting(&self, plugin: &str, account: &str) -> bool {
        self.of_due(plugin, |due| !due.written.contains(account))
            .unwrap_or(false)
    }

    /// Writes what the chats of an account had chosen, for the plugins that
    /// take over. Asked on its worker, before the settings of chats are read.
    /// Answers whether messages wait in the line of sends that did not before.
    pub(super) fn adopt_chats(&self, account: &str, connection: &Connection) -> bool {
        let mut trouble = Vec::new();
        let mut more = Vec::new();
        let mut queued = false;
        for due in lock(&self.legacy).values_mut() {
            if due.written.contains(account) || due.refused.contains(account) {
                continue;
            }
            let old = due.old.accounts.get(account);
            let mut adopted = Ok(());
            if due.feature.plugin == jobs::PLUGIN {
                let terms = jobs::Terms {
                    drop_waiting: due.drop_waiting,
                    late: due.late,
                    covers: &|chat| due.access.covers(account, chat),
                    sends: &self.beside(account, connection, "sends"),
                    ended: read(&self.ended).of(jobs::PLUGIN),
                    now: self.now_ms(),
                };
                match jobs::take_over(connection, &due.old.app, &terms) {
                    Ok(goes) => queued |= goes,
                    Err(error) => adopted = Err(super::super::data::Error::from(error)),
                }
            }
            let adopted = adopted
                .and_then(|()| archive::adopt_chats(connection, due.feature, &due.old.app, old));
            match adopted {
                Ok(state) => {
                    due.written.insert(account.to_owned());
                    if due.late && !state.is_over() {
                        more.push(due.feature.plugin);
                    }
                }
                Err(error) => {
                    due.refused.insert(account.to_owned());
                    trouble.push((due.feature, error));
                }
            }
        }
        for plugin in more {
            self.files.run(move |files| files.ready_again(plugin));
        }
        for (feature, error) in trouble {
            self.not_taken_over(feature);
            let text = format!(
                "What was kept before this was a plugin could not be taken over in an account ({}). It is still there, and the next start tries again.",
                error.code
            );
            self.log(feature.plugin, "parlo", &text);
        }
        queued
    }

    /// Tells the user what the plugin does until its settings are there.
    pub(super) fn not_taken_over(&self, feature: &Feature) {
        self.tell(News::Notice {
            source: "The settings {plugin} had before could not be taken over. What it would look at waits for you. Turn it off and on in Settings > Plugins to try again.",
            args: vec![("plugin", feature.name.to_owned())],
            bad: true,
        });
    }

    /// The account was unlinked or removed.
    pub(super) fn legacy_forgets(&self, account: &str) {
        for due in lock(&self.legacy).values_mut() {
            due.old.accounts.remove(account);
            due.written.remove(account);
        }
        let account = account.to_owned();
        self.files.run(move |files| files.forget_legacy(&account));
    }

    /// The feature whose rows of this account the plugin may still file in this
    /// run. None once they cannot be read: it does without them then.
    pub(super) fn is_filing(&self, plugin: &str, account: &str) -> Option<&'static Feature> {
        self.of_due(plugin, |due| {
            let lost = due.unread.contains(account) || due.refused.contains(account);
            (!lost).then_some(due.feature)
        })
        .flatten()
    }

    /// Has the plugin asked for what `gate::On::ask_for` passed over.
    pub(super) fn ask_for_old(&self, plugin: &str) {
        self.tell(News::Refresh {
            plugin: plugin.to_owned(),
            anchor: Anchor::MessageBand,
            chat: None,
        });
    }

    /// Something of the plugin's, unless there is nothing for it.
    pub(super) fn of_due<T>(&self, plugin: &str, ask: impl FnOnce(&mut Due) -> T) -> Option<T> {
        lock(&self.legacy).get_mut(plugin).map(ask)
    }

    /// Whether the rows of one account can be read now.
    pub(super) fn legacy_account(&self, plugin: &str, account: &str) -> Turn {
        let is_known = read(&self.accounts)
            .iter()
            .any(|known| known.account == account);
        let is_ready = self.link(account).is_some_and(|link| link.is_ready());
        let turn = self.of_due(plugin, |due| {
            if due.unread.contains(account) || due.refused.contains(account) {
                Turn::Lost
            } else if is_ready && due.written.contains(account) {
                Turn::Ready
            } else {
                Turn::Waits
            }
        });
        turn.filter(|_| is_known).unwrap_or(Turn::Unknown)
    }

    /// The accounts whose rows can be read now, and whether one may still
    /// come.
    pub(super) fn legacy_accounts(&self, plugin: &str) -> (Vec<String>, bool) {
        #[cfg(not(test))]
        let mut waits = false;
        #[cfg(test)]
        let mut waits = self
            .account_is_late
            .load(std::sync::atomic::Ordering::Relaxed);
        let mut accounts = Vec::new();
        self.of_due(plugin, |due| {
            for account in read(&self.accounts).iter().map(|known| &known.account) {
                if due.unread.contains(account) {
                    continue;
                }
                let ready = self.link(account).is_some_and(|link| link.is_ready());
                if ready && due.written.contains(account) {
                    accounts.push(account.clone());
                } else {
                    waits |= !due.refused.contains(account);
                }
            }
        });
        accounts.sort();
        (accounts, waits)
    }

    /// The accounts the plugin was handed everything of, each with whether
    /// something was left out, and whether these are all there are.
    pub(super) fn legacy_ended(&self, plugin: &str) -> (Vec<(String, bool)>, bool) {
        let accounts = read(&self.accounts);
        let accounts: Vec<String> = accounts.iter().map(|known| known.account.clone()).collect();
        self.of_due(plugin, |due| {
            let ended =
                |account: &str, item: &&Item| due.ended.contains(&(account.to_owned(), item.name));
            let (of_app, of_accounts): (Vec<&Item>, Vec<&Item>) =
                due.feature.items.iter().partition(|item| item.is_app());
            // A run of one command sees none of the files the others keep, and
            // ends before every account is open.
            let mut whole =
                self.command.get().is_none() && of_app.iter().all(|item| ended("", item));
            let mut done = Vec::new();
            for account in accounts {
                if of_accounts.iter().all(|item| ended(&account, item)) {
                    let withheld = due.withheld.contains(&account);
                    done.push((account, withheld));
                } else {
                    whole = false;
                }
            }
            (done, whole)
        })
        .unwrap_or_default()
    }
}

/// Where one account is, for a plugin that asks for its rows alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Turn {
    Ready,
    /// It is not open yet, or what it kept was not taken over yet.
    Waits,
    /// It cannot be read before the next start.
    Lost,
    Unknown,
}

impl Due {
    pub fn app_rows(&mut self, item: &'static Item) -> Vec<Value> {
        self.ended.insert((String::new(), item.name));
        item.of_app(&self.old.app).into_iter().collect()
    }

    /// A query failed: the account has its turn at the next start, and the
    /// others now.
    pub fn failed(&mut self, account: &str) {
        self.unread.insert(account.to_owned());
    }

    /// Puts the files of the next page in the place of the last one's.
    pub fn give(&mut self, given: Given) -> Given {
        std::mem::replace(&mut self.given, given)
    }

    pub fn handed(&mut self, account: &str, item: &'static Item, ended: bool, withheld: bool) {
        if withheld {
            self.withheld.insert(account.to_owned());
        }
        if ended {
            self.ended.insert((account.to_owned(), item.name));
        }
    }
}
