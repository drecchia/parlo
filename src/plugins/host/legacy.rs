//! Joins an adoption ([`legacy`]) to the host: the files' thread starts it with
//! the plugin, each account's worker writes the settings of its chats, and the
//! plugin's own calls take the rest.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use serde_json::Value;

use super::super::legacy::app::{Access, Old};
use super::super::legacy::archive;
use super::super::legacy::{Feature, Item};
use super::super::ui::Anchor;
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
    /// What it may see of the chats, from the start of this adoption on.
    pub access: Access,
}

/// By plugin.
pub(super) type Shelf = BTreeMap<String, Due>;

impl Shared {
    /// The plugin is about to start, with this to take over. The workers hear
    /// of it before anything the user sends once it is on.
    pub(super) fn legacy_due(&self, feature: &'static Feature, old: Old, access: Access) {
        let due = Due {
            feature,
            old,
            written: BTreeSet::new(),
            refused: BTreeSet::new(),
            ended: BTreeSet::new(),
            withheld: BTreeSet::new(),
            unread: BTreeSet::new(),
            access,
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
    pub(super) fn adopt_chats(&self, account: &str, connection: &Connection) {
        let mut trouble = Vec::new();
        for due in lock(&self.legacy).values_mut() {
            if due.written.contains(account) || due.refused.contains(account) {
                continue;
            }
            let old = due.old.accounts.get(account);
            match archive::adopt_chats(connection, due.feature, old) {
                Ok(_) => {
                    due.written.insert(account.to_owned());
                }
                Err(error) => {
                    due.refused.insert(account.to_owned());
                    trouble.push((due.feature, error));
                }
            }
        }
        for (feature, error) in trouble {
            self.not_taken_over(feature);
            let text = format!(
                "What was kept before this was a plugin could not be taken over in an account ({}). It is still there, and the next start tries again.",
                error.code
            );
            self.log(feature.plugin, "parlo", &text);
        }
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

    /// The accounts whose rows can be read now, and whether one may still
    /// come.
    pub(super) fn legacy_accounts(&self, plugin: &str) -> (Vec<String>, bool) {
        let mut waits = false;
        let mut accounts = Vec::new();
        self.of_due(plugin, |due| {
            for account in &*read(&self.accounts) {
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
        let accounts = read(&self.accounts).clone();
        self.of_due(plugin, |due| {
            let ended =
                |account: &str, item: &&Item| due.ended.contains(&(account.to_owned(), item.name));
            let (of_app, of_accounts): (Vec<&Item>, Vec<&Item>) =
                due.feature.items.iter().partition(|item| item.is_app());
            let mut whole = of_app.iter().all(|item| ended("", item));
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

    pub fn handed(&mut self, account: &str, item: &'static Item, ended: bool, withheld: bool) {
        if withheld {
            self.withheld.insert(account.to_owned());
        }
        if ended {
            self.ended.insert((account.to_owned(), item.name));
        }
    }
}
