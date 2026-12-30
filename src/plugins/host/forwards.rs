//! The user's confirmation in the Forward dialog, between the window, the
//! worker of the account the messages are in, the plugin, and the worker of the
//! account the copies leave from. The rules are in
//! [`forward`](super::super::forward).

use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use super::super::authorize::Thing;
use super::super::engine::{Allowed, Reply};
use super::super::forward::{Next, Offer, SILENCE};
use super::super::manifest::MESSAGES_SEND;
use super::super::outbox::{Cause, Change, Seen};
use super::super::types::{ChatRef, Error, Event, ForwardConfirmed, TicketChanged, draft};
use super::gate::{self, made, sends};
use super::{Label, Place, Shared, lock, read};

/// How the last confirmation went.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Forwarding {
    /// The plugin has it.
    Waiting,
    /// Nothing was sent, and why.
    Refused(Label),
    /// The plugin does the rest.
    Taken,
}

/// The one confirmation there can be: the dialog is one.
#[derive(Default)]
pub(super) struct Forwards {
    /// Tells it from those before, whose answers may still come.
    number: u64,
    since: Duration,
    /// Until the plugin accepts it.
    offer: Option<Offer>,
    /// The plugin and the id of the delivery, until it is over or kept.
    cause: Option<(String, String)>,
    began: Option<i64>,
    state: Option<Forwarding>,
}

impl Forwards {
    fn over(&mut self, state: Forwarding) {
        self.offer = None;
        self.cause = None;
        self.state = Some(state);
    }
}

fn silent() -> Label {
    "The plugin did not answer. Nothing was sent.".into()
}

impl Shared {
    fn forwards(&self) -> MutexGuard<'_, Forwards> {
        lock(&self.forwards)
    }

    /// The user confirmed the dialog with a row of the plugin's.
    pub(crate) fn confirm_forward(&self, plugin: &str, forward: ForwardConfirmed) {
        let link = self.link(&forward.from.account);
        let mut forwards = self.forwards();
        forwards.number += 1;
        forwards.since = sends::now().clock;
        forwards.over(Forwarding::Waiting);
        let asked = link.is_some_and(|link| {
            link.send(gate::Op::Made(Box::new(made::Op::Forward {
                number: forwards.number,
                plugin: plugin.to_owned(),
                forward,
            })))
        });
        if !asked {
            forwards.over(Forwarding::Refused(silent()));
        }
    }

    /// The user closed the dialog: whatever the plugin says now, it did not
    /// happen.
    pub(crate) fn forget_forward(&self) {
        let mut forwards = self.forwards();
        forwards.number += 1;
        forwards.over(Forwarding::Waiting);
        forwards.state = None;
    }

    /// How the last confirmation stands, and when to ask again while it waits.
    pub(crate) fn forwarding(&self) -> Option<(Forwarding, Option<Duration>)> {
        let mut forwards = self.forwards();
        let state = forwards.state.clone()?;
        if state != Forwarding::Waiting {
            return Some((state, None));
        }
        let now = sends::now().clock;
        // Once it accepted, only the disk is waited for.
        let accepted = forwards.cause.is_some() && forwards.offer.is_none();
        let until = forwards.since + SILENCE;
        if now >= until && !accepted {
            forwards.over(Forwarding::Refused(silent()));
            return Some((Forwarding::Refused(silent()), None));
        }
        let left = until.saturating_sub(now);
        Some((state, Some(left.max(Duration::from_millis(100)))))
    }

    /// The messages were looked at.
    pub(super) fn offer_forward(
        self: &Arc<Self>,
        number: u64,
        plugin: &str,
        forward: ForwardConfirmed,
        seen: Result<Vec<Seen>, Error>,
        began: Option<i64>,
    ) {
        let mut forwards = self.forwards();
        if forwards.number != number || forwards.state != Some(Forwarding::Waiting) {
            return;
        }
        let since = forwards.since;
        let given = seen.ok().and_then(|seen| {
            let id = self.give_forward(number, plugin, None, &forward, began)?;
            Some((Offer::new(plugin, &id, forward, seen, since), id))
        });
        match given {
            Some((offer, id)) => {
                forwards.offer = Some(offer);
                forwards.cause = Some((plugin.to_owned(), id));
                forwards.began = began;
            }
            None => forwards.over(Forwarding::Refused("The plugin could not take it.".into())),
        }
        drop(forwards);
        self.waker.wake();
    }

    /// Called with the state locked, so that the plugin's next call waits until
    /// the id is known.
    fn give_forward(
        self: &Arc<Self>,
        number: u64,
        plugin: &str,
        again: Option<String>,
        forward: &ForwardConfirmed,
        began: Option<i64>,
    ) -> Option<String> {
        let link = self.link(&forward.from.account)?;
        let payload = serde_json::to_value(forward).ok()?;
        let reply = Reply::once(move |answer| {
            link.send(gate::Op::Made(Box::new(made::Op::Forwarded {
                number,
                answer,
            })));
        });
        let (shared, id) = (Arc::downgrade(self), plugin.to_owned());
        let from = forward.from.clone();
        let allowed: Allowed = Arc::new(move || {
            shared.upgrade().is_some_and(|shared| {
                let thing = Thing::Tree(draft::FORWARD_DESTINATION);
                shared
                    .live(&id)
                    .is_some_and(|live| shared.allow_chat(&live, thing, &from).is_ok())
            })
        });
        let account = forward.from.account.clone();
        self.engine
            .forward(plugin, again, account, payload, began, allowed, reply)
    }

    pub(super) fn forward_answered(self: &Arc<Self>, number: u64, answer: Result<String, Error>) {
        let mut forwards = self.forwards();
        if forwards.number != number {
            return;
        }
        let Some(mut offer) = forwards.offer.take() else {
            return;
        };
        let now = sends::now().clock;
        let forward = offer.payload();
        let to = forward.to.first().map_or(&forward.from, |to| &to.chat);
        let to = to.account.clone();
        let next = match answer {
            Err(error) if Reply::is_ended(&error) => match offer.died(now) {
                Next::Again => {
                    let again = forwards.cause.clone();
                    let given = again.and_then(|(plugin, id)| {
                        let (forward, began) = (offer.payload(), forwards.began);
                        self.give_forward(number, &plugin, Some(id), forward, began)
                    });
                    if given.is_some() {
                        forwards.offer = Some(offer);
                        return;
                    }
                    Next::Refused(silent())
                }
                next => next,
            },
            answer => offer.answered(answer.map(drop), now),
        };
        match next {
            Next::Accepted(confirmation) => {
                let asked = self.link(&to).is_some_and(|link| {
                    link.send(gate::Op::Made(Box::new(made::Op::Confirm {
                        number,
                        confirmation,
                    })))
                });
                if !asked {
                    forwards.over(Forwarding::Refused(not_kept()));
                }
            }
            Next::Refused(why) => forwards.over(Forwarding::Refused(why)),
            Next::Again => {}
        }
        drop(forwards);
        self.waker.wake();
    }

    /// Whether what the plugin accepted is on the disk of the account the
    /// copies leave from.
    pub(super) fn forward_kept(&self, number: u64, kept: bool) {
        let mut forwards = self.forwards();
        if forwards.number != number {
            return;
        }
        forwards.over(if kept {
            Forwarding::Taken
        } else {
            Forwarding::Refused(not_kept())
        });
        drop(forwards);
        self.waker.wake();
    }

    /// What this delivery to the plugin is, but for a confirmation it accepted,
    /// which is in the archive the copies leave from.
    pub(super) fn cause(&self, plugin: &str, cause: &str) -> Cause {
        self.cause_in(plugin, cause, None)
    }

    /// The same, where only what the user did in `account` counts.
    pub(super) fn cause_in(&self, plugin: &str, cause: &str, account: Option<&str>) -> Cause {
        let unanswered = |(by, id): &(String, String)| by == plugin && id == cause;
        if self.forwards().cause.as_ref().is_some_and(unanswered) {
            return Cause::Unanswered;
        }
        if self.is_awaited(plugin, cause) {
            return Cause::Awaited;
        }
        let gestures = lock(&self.gestures);
        let mut of = gestures
            .iter()
            .filter(|gesture| gesture.is(plugin, Some(cause)))
            .filter_map(|gesture| gesture.chat.as_ref());
        of.find(|chat| account.is_none_or(|account| chat.account == account))
            .map_or(Cause::Over, |chat| Cause::Gesture(chat.chat.clone()))
    }

    /// A chat was emptied, or with none its account is gone: what was confirmed
    /// of it leaves from no other account any more.
    pub(super) fn source_gone(&self, account: &str, chat: Option<&str>) {
        for (other, link) in &*read(&self.links) {
            if other != account {
                link.send(gate::Op::Made(Box::new(made::Op::SourceGone {
                    account: account.to_owned(),
                    chat: chat.map(str::to_owned),
                })));
            }
        }
    }

    /// Tells the plugin what became of a send of its own, if it wants to hear.
    pub(super) fn tell_ticket(self: &Arc<Self>, change: Change) {
        let Change {
            plugin,
            ticket,
            of_nobody,
        } = change;
        let name = draft::TICKET_CHANGED;
        let Some(live) = self.live(&plugin) else {
            return;
        };
        if !live.manifest.events.iter().any(|entry| entry.event == name) {
            return;
        }
        let (chat, of) = (ticket.chat.clone(), ticket.ticket.clone());
        let Ok(payload) = serde_json::to_value(Event::TicketChanged(TicketChanged { ticket }))
        else {
            return;
        };
        let (shared, id) = (Arc::downgrade(self), live.id.clone());
        let to = chat.clone();
        let allowed: Allowed = Arc::new(move || {
            shared.upgrade().is_some_and(|shared| {
                let place = Place::Account(&to.account);
                let link = shared.link(&to.account);
                let here = link.and_then(|link| link.chat(&to.chat)).is_some();
                shared.live(&id).is_some_and(|live| {
                    // It may have been locked since.
                    (of_nobody
                        || !here
                        || shared.allow_chat(&live, Thing::Event(name), &to).is_ok())
                        && shared.allow(&live, Thing::Event(name), place).is_ok()
                        && shared
                            .allow(&live, Thing::Call(MESSAGES_SEND), place)
                            .is_ok()
                })
            })
        });
        self.engine.changed(&plugin, chat, &of, payload, allowed);
    }

    /// Whether the chat is the account's own, with itself.
    pub(super) fn is_me(&self, account: &str, chat: &str) -> bool {
        let user = |id: &str| {
            let user = id.split_once('@').map_or(id, |(user, _)| user);
            user.split_once(':')
                .map_or(user, |(user, _)| user)
                .to_owned()
        };
        read(&self.accounts)
            .iter()
            .filter(|known| known.account == account)
            .filter_map(|known| known.id.as_deref())
            .any(|me| chat.ends_with("@s.whatsapp.net") && user(me) == user(chat))
    }

    /// Whether a place the user could forward to is one the plugin may use.
    pub(crate) fn may_forward(&self, plugin: &str, chat: &ChatRef) -> bool {
        let thing = Thing::Tree(draft::FORWARD_DESTINATION);
        self.live(plugin)
            .is_some_and(|live| self.allow_chat(&live, thing, chat).is_ok())
    }
}

fn not_kept() -> Label {
    "Parlo could not write it down. Nothing was sent.".into()
}
