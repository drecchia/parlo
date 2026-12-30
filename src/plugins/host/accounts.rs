//! The accounts as plugins know them: `chats.accounts`, and the events that are
//! about an account and none of its chats.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::super::authorize::{Place, Thing};
use super::super::condition::Facts;
use super::super::engine::Allowed;
use super::super::manifest::MESSAGES_READ;
use super::super::types::{
    Account, AccountChange, AccountChanged, AccountState, Accounts, AppStarted, Error, Event, draft,
};
use super::{Live, Shared, lock, read, write};

/// What became of the accounts. `unlinked` has those that were seen without a
/// number: one that connects after that was linked, and did not come back.
/// Nothing is told of the accounts Parlo starts with.
fn changes(
    before: &[Account],
    now: &[Account],
    unlinked: &mut BTreeSet<String>,
) -> Vec<AccountChanged> {
    let mut changes = Vec::new();
    let mut tell = |account: &Account, change, state| {
        changes.push(AccountChanged {
            account: account.account.clone(),
            change,
            state,
        });
    };
    for gone in before {
        if !now.iter().any(|account| account.account == gone.account) {
            unlinked.remove(&gone.account);
            tell(gone, AccountChange::Removed, AccountState::LoggedOut);
        }
    }
    for account in now {
        let state = account.state;
        if matches!(state, AccountState::NeedsLinking | AccountState::LoggedOut) {
            unlinked.insert(account.account.clone());
        }
        let connects = state == AccountState::Connected;
        let linked = connects && unlinked.remove(&account.account);
        let Some(old) = before.iter().find(|old| old.account == account.account) else {
            if linked || (connects && !before.is_empty()) {
                tell(account, AccountChange::Linked, state);
            }
            continue;
        };
        if linked {
            tell(account, AccountChange::Linked, state);
        } else if old.state != state {
            tell(account, AccountChange::State, state);
        }
        let known = old.id.is_some() && old.id != account.id;
        if old.name != account.name || (known && !linked) {
            tell(account, AccountChange::Profile, state);
        }
    }
    changes
}

impl Shared {
    /// Whether the window has this account, open or not.
    pub(super) fn has_account(&self, account: &str) -> bool {
        read(&self.accounts)
            .iter()
            .any(|known| known.account == account)
    }

    /// Whether what is in its archive can be read.
    pub(in crate::plugins) fn is_open(&self, account: &str) -> bool {
        self.link(account).is_some_and(|link| link.is_ready())
    }

    pub(crate) fn known_accounts(&self) -> Vec<Account> {
        read(&self.accounts).clone()
    }

    /// The accounts there are, in the window's order.
    pub(crate) fn set_accounts(self: &Arc<Self>, now: Vec<Account>) {
        if *read(&self.accounts) == now {
            return;
        }
        let before = std::mem::replace(&mut *write(&self.accounts), now.clone());
        let changes = changes(&before, &now, &mut lock(&self.unlinked));
        for changed in changes {
            let account = changed.account.clone();
            let event = Event::AccountChanged(changed);
            for live in self.all_live() {
                // One whose code is not ready asks for the accounts when it is.
                self.tell_of_account(&live, draft::ACCOUNT_CHANGED, &event, &account);
            }
        }
    }

    /// The answer of `chats.accounts`: those the plugin is on for.
    pub(super) fn accounts_of(&self, live: &Live) -> Result<Accounts, Error> {
        let thing = Thing::Call(MESSAGES_READ);
        self.allow(live, Thing::Own, Place::App)?;
        if !live.grant().consent.capabilities.contains(MESSAGES_READ) {
            self.allow(live, thing, Place::App)?;
        }
        let mut accounts = read(&self.accounts).clone();
        accounts.retain(|account| {
            self.allow(live, thing, Place::Account(&account.account))
                .is_ok()
        });
        for account in &mut accounts {
            let link = self.link(&account.account);
            account.open = link.as_ref().is_some_and(|link| link.is_ready());
            // One without a number says so once it is known to keep nothing, or
            // who asks would take what cannot be read yet for what is not there.
            let keeps = link.is_none_or(|link| link.keeps.load(Ordering::Relaxed));
            let unlinked = matches!(
                account.state,
                AccountState::NeedsLinking | AccountState::LoggedOut
            );
            if unlinked && keeps && !account.open {
                account.state = AccountState::Starting;
            }
        }
        Ok(Accounts { accounts })
    }

    /// Hands the plugin an event about an account, if its manifest asks for it.
    /// False while its code is not ready, and then it was not handed over.
    pub(super) fn tell_of_account(
        self: &Arc<Self>,
        live: &Live,
        name: &'static str,
        event: &Event,
        account: &str,
    ) -> bool {
        if !live.manifest.events.iter().any(|entry| entry.event == name) {
            return true;
        }
        if self.engine.status(&live.id).is_none() {
            return false;
        }
        let Ok(payload) = serde_json::to_value(event) else {
            return true;
        };
        let (shared, id, of) = (Arc::downgrade(self), live.id.clone(), account.to_owned());
        let allowed: Allowed = Arc::new(move || {
            let Some(shared) = shared.upgrade() else {
                return false;
            };
            let Some(live) = shared.live(&id) else {
                return false;
            };
            let place = Place::Account(&of);
            shared.allow(&live, Thing::Event(name), place).is_ok()
                && live.manifest.events.iter().any(|entry| {
                    entry.event == name && shared.holds(&live, &entry.when, &Facts::default(), None)
                })
        });
        if allowed() {
            let began = Some(super::super::data::lifecycle::began());
            self.engine
                .event(&live.id, None, payload, began, allowed, None);
        }
        true
    }

    /// Hands the plugin `app.started`, as [`Self::tell_of_account`] does.
    pub(super) fn tell_started(self: &Arc<Self>, live: &Live, account: &str) -> bool {
        let event = Event::AppStarted(AppStarted {
            account: account.to_owned(),
        });
        self.tell_of_account(live, draft::APP_STARTED, &event, account)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, state: AccountState) -> Account {
        Account {
            account: id.into(),
            id: None,
            name: "Shop".into(),
            default: false,
            open: false,
            state,
            reason: None,
        }
    }

    #[test]
    fn a_number_that_connects_was_linked_only_if_there_was_none() {
        use AccountChange::{Linked, Profile, Removed, State};
        use AccountState::{Connected, Connecting, Disconnected, NeedsLinking, Starting};
        let mut unlinked = BTreeSet::new();
        let mut now = Vec::new();
        let mut then = |next: Vec<Account>| {
            let told = changes(&now, &next, &mut unlinked);
            now = next;
            told.into_iter()
                .map(|changed| (changed.account, changed.change))
                .collect::<Vec<_>>()
        };
        let one = |state| account("1", state);
        assert!(then(vec![one(Starting)]).is_empty());
        assert_eq!(then(vec![one(Connecting)]), [("1".into(), State)]);
        assert_eq!(then(vec![one(Connected)]), [("1".into(), State)]);
        assert_eq!(then(vec![one(Disconnected)]), [("1".into(), State)]);
        assert_eq!(then(vec![one(Connected)]), [("1".into(), State)]);

        let two = |state| vec![one(Connected), account("2", state)];
        assert!(then(two(NeedsLinking)).is_empty());
        assert_eq!(then(two(Connecting)), [("2".into(), State)]);
        assert_eq!(then(two(Connected)), [("2".into(), Linked)]);

        // Its number and name come with the first connection.
        let mut named = two(Connected);
        named[1].id = Some("15550000001@s.whatsapp.net".into());
        assert!(then(named.clone()).is_empty());
        named[1].name = "Ada".into();
        assert_eq!(then(named), [("2".into(), Profile)]);
        assert_eq!(then(vec![one(Connected)]), [("2".into(), Removed)]);
    }
}
