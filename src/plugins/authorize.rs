//! The one answer to "may this plugin do this here?".
//!
//! It stands before every call, delivery, record and tree. A chat the plugin
//! may not see, a locked one and one that is not there all get the same
//! refusal, [`out_of_scope`], so that asking tells the plugin nothing.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::consent::Consent;
use super::manifest;
use super::types::{Error, code};

/// What the user gave an enabled plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Grant {
    pub consent: Consent,
    pub scope: Scope,
    /// The user's switch "Include locked chats".
    #[serde(default)]
    pub locked_chats: bool,
}

impl Grant {
    /// None for a plugin that other programs can ask: it never sees them.
    pub fn may_see_locked(&self) -> Option<bool> {
        (!self.consent.has_door()).then_some(self.locked_chats)
    }

    pub fn sees_locked(&self) -> bool {
        self.may_see_locked() == Some(true)
    }
}

/// Where the user enabled the plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    EveryAccount,
    Accounts(BTreeSet<String>),
    /// By account: chat ids repeat across accounts.
    Chats(BTreeMap<String, BTreeSet<String>>),
}

#[derive(Clone, Copy, Debug)]
pub enum Thing<'a> {
    /// A host function that needs this capability.
    Call(&'a str),
    /// What every enabled plugin may do: its own records and settings, its log.
    Own,
    /// Delivering this event.
    Event(&'a str),
    /// Asking a hook of this stage about what the user sends.
    Hook(&'a str),
    /// Storing or drawing a tree at this anchor.
    Tree(&'a str),
    /// Delivering what the user did in a tree at this anchor.
    Action(&'a str),
}

#[derive(Clone, Copy, Debug)]
pub enum Place<'a> {
    /// No account: an app record, a provider call. Nothing is read from the
    /// user's chats here, since the scope could not be checked.
    App,
    /// An account as a whole. Whoever answers with several chats asks again
    /// for each of them, and leaves out those that are refused.
    Account(&'a str),
    Chat {
        account: &'a str,
        /// The canonical id.
        chat: &'a str,
        /// The phone locked it.
        locked: bool,
    },
}

/// What the account's policy says. The first ones come with the guardian
/// account, in phase 7.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Policy {
    #[default]
    None,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Now {
    /// The policy of the account asked about.
    pub policy: Policy,
    /// Parlo waits for its unlock code.
    pub app_locked: bool,
}

pub fn authorize(grant: &Grant, thing: Thing<'_>, place: Place<'_>, now: Now) -> Result<(), Error> {
    // First what does not depend on the place, so that it cannot tell places
    // apart.
    let consent = &grant.consent;
    let (granted, name) = match thing {
        Thing::Own => (true, ""),
        Thing::Call(capability) => (consent.capabilities.contains(capability), capability),
        Thing::Event(event) => (consent.events.iter().any(|e| e.name == event), event),
        Thing::Hook(stage) => (
            consent.hooks.iter().any(|hook| hook.entry.name == stage),
            stage,
        ),
        Thing::Tree(anchor) | Thing::Action(anchor) => {
            (consent.anchors.iter().any(|a| a.name == anchor), anchor)
        }
    };
    if !granted {
        return Err(Error::new(
            code::CAPABILITY_DENIED,
            format!("the user did not grant {name:?}: declare it in the manifest"),
        ));
    }

    match now.policy {
        Policy::None => {}
    }
    let reads = match thing {
        Thing::Call(name) => manifest::capability(name).is_none_or(|known| known.reads),
        Thing::Own | Thing::Event(_) | Thing::Hook(_) | Thing::Tree(_) | Thing::Action(_) => false,
    };
    let in_scope = match (&grant.scope, place) {
        (_, Place::App) => !reads,
        (Scope::EveryAccount, _) => true,
        (Scope::Accounts(accounts), Place::Account(account) | Place::Chat { account, .. }) => {
            accounts.contains(account)
        }
        (Scope::Chats(chats), Place::Account(account)) => {
            chats.get(account).is_some_and(|chats| !chats.is_empty())
        }
        (Scope::Chats(chats), Place::Chat { account, chat, .. }) => {
            chats.get(account).is_some_and(|chats| chats.contains(chat))
        }
    };
    let hidden = matches!(place, Place::Chat { locked: true, .. }) && !grant.sees_locked();
    if !in_scope || hidden {
        return Err(out_of_scope());
    }

    if now.app_locked && matches!(thing, Thing::Action(_)) {
        return Err(Error::new(code::UNAVAILABLE, "Parlo is locked").retryable());
    }
    Ok(())
}

/// The refusal for a place the plugin may not see. A call that looks for a chat
/// or an account and does not find it answers with this too: any other answer
/// would tell a locked chat from none.
pub fn out_of_scope() -> Error {
    Error::new(
        code::OUT_OF_SCOPE,
        "there is no such chat or account among those the plugin may use",
    )
}

#[cfg(test)]
mod tests {
    use super::super::manifest::tests::with;
    use super::*;

    const READ: Thing<'_> = Thing::Call("messages:read");
    const EXIT: Thing<'_> = Thing::Call("llm:use");
    const NOW: Now = Now {
        policy: Policy::None,
        app_locked: false,
    };

    fn grant(scope: Scope) -> Grant {
        let manifest = with(
            "[[capabilities]]\nkind = \"llm:use\"\n[[events]]\nevent = \"message.stored\"\n[[contributes.message-menu]]\nid = \"a\"",
        )
        .unwrap();
        Grant {
            consent: Consent::of(&manifest),
            scope,
            locked_chats: false,
        }
    }

    fn chat<'a>(account: &'a str, chat: &'a str) -> Place<'a> {
        Place::Chat {
            account,
            chat,
            locked: false,
        }
    }

    const EVERYTHING: [Thing<'_>; 6] = [
        READ,
        EXIT,
        Thing::Own,
        Thing::Event("message.stored"),
        Thing::Tree("message-menu"),
        Thing::Action("message-menu"),
    ];

    #[test]
    fn a_locked_chat_answers_like_one_that_is_not_there() {
        let mut grant = grant(Scope::EveryAccount);
        let locked = Place::Chat {
            account: "1",
            chat: "secret",
            locked: true,
        };
        for thing in EVERYTHING {
            assert_eq!(authorize(&grant, thing, chat("1", "open"), NOW), Ok(()));
            let refusal = authorize(&grant, thing, locked, NOW).unwrap_err();
            assert_eq!(refusal, out_of_scope(), "{thing:?}");
            assert_eq!(refusal.code, code::OUT_OF_SCOPE);
        }
        // Nor does the app lock make a difference between them.
        let now = Now {
            app_locked: true,
            ..NOW
        };
        assert_eq!(
            authorize(&grant, Thing::Action("message-menu"), locked, now),
            Err(out_of_scope())
        );
        grant.locked_chats = true;
        for thing in EVERYTHING {
            assert_eq!(authorize(&grant, thing, locked, NOW), Ok(()));
        }
    }

    #[test]
    fn nothing_works_outside_the_chosen_accounts() {
        let grant = grant(Scope::Accounts(BTreeSet::from(["1".to_owned()])));
        for thing in EVERYTHING {
            assert_eq!(authorize(&grant, thing, Place::Account("1"), NOW), Ok(()));
            assert_eq!(authorize(&grant, thing, chat("1", "a"), NOW), Ok(()));
            for place in [Place::Account("2"), chat("2", "a")] {
                assert_eq!(authorize(&grant, thing, place, NOW), Err(out_of_scope()));
            }
        }
        assert_eq!(authorize(&grant, EXIT, Place::App, NOW), Ok(()));
    }

    #[test]
    fn nothing_is_read_without_saying_from_which_account() {
        for scope in [
            Scope::EveryAccount,
            Scope::Accounts(BTreeSet::from(["1".to_owned()])),
        ] {
            let grant = grant(scope);
            assert_eq!(
                authorize(&grant, READ, Place::App, NOW),
                Err(out_of_scope())
            );
            for thing in [EXIT, Thing::Own] {
                assert_eq!(authorize(&grant, thing, Place::App, NOW), Ok(()));
            }
        }
    }

    #[test]
    fn a_chosen_chat_is_chosen_in_its_own_account_only() {
        let mut grant = grant(Scope::Chats(BTreeMap::from([(
            "1".to_owned(),
            BTreeSet::from(["a".to_owned()]),
        )])));
        assert_eq!(authorize(&grant, READ, chat("1", "a"), NOW), Ok(()));
        assert_eq!(authorize(&grant, READ, Place::Account("1"), NOW), Ok(()));
        for place in [chat("1", "b"), chat("2", "a"), Place::Account("2")] {
            assert_eq!(authorize(&grant, READ, place, NOW), Err(out_of_scope()));
        }
        // Choosing a chat does not turn on the switch for locked ones.
        let locked = Place::Chat {
            account: "1",
            chat: "a",
            locked: true,
        };
        assert_eq!(authorize(&grant, READ, locked, NOW), Err(out_of_scope()));
        // The switch does not reach past the scope.
        grant.locked_chats = true;
        let other = Place::Chat {
            account: "1",
            chat: "b",
            locked: true,
        };
        assert_eq!(authorize(&grant, READ, other, NOW), Err(out_of_scope()));
    }

    #[test]
    fn what_was_not_granted_is_denied_before_the_place_is_looked_at() {
        let mut grant = grant(Scope::EveryAccount);
        grant.consent = Consent::of(&with("").unwrap());
        for thing in [
            READ,
            EXIT,
            Thing::Event("message.stored"),
            Thing::Tree("message-menu"),
            Thing::Action("message-menu"),
        ] {
            let open = authorize(&grant, thing, chat("1", "a"), NOW).unwrap_err();
            let locked = Place::Chat {
                account: "1",
                chat: "a",
                locked: true,
            };
            assert_eq!(open.code, code::CAPABILITY_DENIED);
            assert_eq!(authorize(&grant, thing, locked, NOW), Err(open));
        }
    }

    #[test]
    fn under_the_app_lock_only_what_the_user_does_waits() {
        let grant = grant(Scope::EveryAccount);
        let now = Now {
            app_locked: true,
            ..NOW
        };
        let refusal =
            authorize(&grant, Thing::Action("message-menu"), chat("1", "a"), now).unwrap_err();
        assert_eq!(refusal.code, code::UNAVAILABLE);
        assert!(refusal.retryable);
        for thing in [READ, EXIT, Thing::Own, Thing::Event("message.stored")] {
            assert_eq!(authorize(&grant, thing, chat("1", "a"), now), Ok(()));
        }
    }
}
