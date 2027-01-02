//! The call that is up here: who hears of it, and what plugins keep of it.
//!
//! Who hears is settled when the call is set up, as is who gets its sound: a
//! call that began while a plugin's setting was on is followed to its end.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::super::super::authorize::{Place, Thing, out_of_scope};
use super::super::super::condition::Facts;
use super::super::super::data::{calls, lifecycle, trees};
use super::super::super::engine::Allowed;
use super::super::super::legacy::calls::ALLOWED;
use super::super::super::manifest::{CALLS_AUDIO, Hears};
use super::super::super::types::{
    CallChanged, CallOutcome, CallPhase, CallRef, ChatKind, ChatRef, Error, Event, code, draft,
};
use super::super::{ChatFacts, Live, News, Shared, StandsFor};
use super::sends::kind_of;
use super::{Gate, On, Op};
use crate::archive::Archive;
use crate::model::CallStatus;

/// A call as the worker has it now.
#[derive(Clone, Debug)]
pub struct Call {
    /// The number the window and the tap have for it.
    pub generation: u64,
    /// WhatsApp's. Empty until the call was offered.
    pub id: String,
    /// None for a call by link.
    pub chat: Option<String>,
    /// Unix seconds.
    pub began: i64,
    pub from_me: bool,
    pub video: bool,
    pub group: bool,
    pub link: bool,
    /// Whether it still rings here, with nobody's answer.
    pub rings: bool,
    /// Both sides talk.
    pub active: bool,
    pub muted: bool,
    /// How it went, once it is over.
    pub outcome: Option<CallStatus>,
}

#[derive(Default)]
pub(super) struct Calls {
    up: Option<Up>,
    /// Ends that wait for a plugin whose code is not ready.
    untold: Vec<(String, Call)>,
}

struct Up {
    call: Call,
    /// The plugins that were asked about, and those of them that hear.
    judged: BTreeSet<String>,
    hears: BTreeSet<String>,
    /// Those that were told it is active.
    told: BTreeSet<String>,
    /// It is written down, so that it can own something.
    noted: bool,
}

impl Gate {
    /// The state of the call this account has. Its end comes with
    /// [`Self::call_over`].
    pub fn call(&mut self, archive: &Archive, call: Call) {
        let Some(on) = &self.on else {
            return;
        };
        let up = match &mut self.calls.up {
            Some(up) if up.call.generation == call.generation => {
                up.call = call;
                up
            }
            up => up.insert(Up {
                call,
                judged: BTreeSet::new(),
                hears: BTreeSet::new(),
                told: BTreeSet::new(),
                noted: false,
            }),
        };
        super::super::lock(&on.shared.calls_up).insert(on.account.clone(), up.call.clone());
        // Before anything of it is kept: whose call it is, is known only now.
        on.shared.hush();
        let audio = &on.shared.audio;
        audio.follow(up.call.generation, up.call.active, up.call.muted);
        if !up.call.rings {
            on.judge(up);
        }
        if up.call.active {
            on.tell_active(archive, up);
        }
    }

    /// The call ended, and is filed.
    pub fn call_over(&mut self, archive: &Archive, call: Call) {
        let Some(on) = &self.on else {
            return;
        };
        let mut up = match self.calls.up.take() {
            Some(up) if up.call.generation == call.generation => up,
            _ => Up {
                call: call.clone(),
                judged: BTreeSet::new(),
                hears: BTreeSet::new(),
                told: BTreeSet::new(),
                noted: false,
            },
        };
        up.call = call;
        up.call.active = false;
        on.judge(&mut up);
        on.note(archive, &mut up);
        let generation = up.call.generation;
        // Who listens hears of the end once it read the last of the sound.
        let mut now = up.hears.clone();
        now.retain(|plugin| !on.shared.audio.has(generation, plugin));
        let waits = on.shared.audio.end(generation, |plugin| {
            if !up.hears.contains(plugin) {
                return None;
            }
            let (link, plugin, call) = (
                Arc::downgrade(&on.link),
                plugin.to_owned(),
                Box::new(up.call.clone()),
            );
            Some(Box::new(move || {
                if let Some(link) = link.upgrade() {
                    link.send(Op::CallOver { plugin, call });
                }
            }))
        });
        // Who was still starting may open its sound yet. What stays of it then
        // is a call with no sound, until the next one takes its place.
        if !waits {
            super::super::lock(&on.shared.calls_up).remove(&on.account);
        }
        for plugin in now {
            self.tell_over(plugin, up.call.clone());
        }
    }

    /// No plugin is on any more, so nobody hears how the call goes on.
    pub(super) fn calls_unheard(&mut self, shared: &Shared, account: &str) {
        self.calls.untold.clear();
        super::super::lock(&shared.calls_up).remove(account);
        if let Some(up) = self.calls.up.take() {
            shared.audio.end(up.call.generation, |_| None);
        }
    }

    /// A call that never came up: nothing is told of it.
    pub fn call_dropped(&mut self, generation: u64) {
        if let Some(on) = &self.on {
            on.shared.audio.end(generation, |_| None);
            super::super::lock(&on.shared.calls_up).retain(|_, call| call.generation != generation);
        }
        let of = |up: &mut Up| up.call.generation == generation;
        self.calls.up.take_if(of);
    }

    pub(super) fn tell_over(&mut self, plugin: String, call: Call) {
        let Some(on) = &self.on else {
            return;
        };
        let Some(live) = on.shared.live(&plugin) else {
            return;
        };
        if on.shared.engine.status(&plugin).is_none() {
            self.calls.untold.push((plugin, call));
            return;
        }
        on.tell_call(&live, &call, false);
    }

    /// The plugin handled a `ready`: it may have lost a call that is up.
    pub(super) fn call_again(&mut self, archive: &Archive, plugin: &str) {
        if let Some(on) = &self.on
            && let Some(up) = &mut self.calls.up
            && !up.call.rings
        {
            on.judge(up);
            up.told.remove(plugin);
            if up.call.active {
                on.tell_active(archive, up);
            }
        }
    }

    /// Some plugin's code is ready.
    pub(super) fn call_waited(&mut self, archive: &Archive) {
        for (plugin, call) in std::mem::take(&mut self.calls.untold) {
            self.tell_over(plugin, call);
        }
        if let Some(on) = &self.on
            && let Some(up) = &mut self.calls.up
            && up.call.active
        {
            on.judge(up);
            on.tell_active(archive, up);
        }
    }
}

impl On {
    /// Settles who hears of the call, for the plugins that were not asked about
    /// yet: those that were not on when it was set up.
    fn judge(&self, up: &mut Up) {
        for live in self.shared.all_live() {
            if up.judged.insert(live.id.clone())
                && let Some(facts) = self.shared.call_facts(&self.account, &up.call)
                && self
                    .shared
                    .may_hear_call(&live, &self.account, &up.call)
                    .is_ok()
                && live.manifest.events.iter().any(|entry| {
                    entry.event == draft::CALL_CHANGED
                        && self.shared.holds(
                            &live,
                            &entry.when,
                            &facts,
                            self.shared.chat_of(&self.account, &up.call).as_ref(),
                        )
                })
            {
                up.hears.insert(live.id.clone());
            }
        }
    }

    /// Writes the call down, if a plugin may keep something of it.
    fn note(&self, archive: &Archive, up: &mut Up) {
        let Some(chat) = &up.call.chat else {
            return;
        };
        let wanted = self.shared.all_live().iter().any(|live| {
            up.hears.contains(&live.id)
                || live
                    .manifest
                    .contributes
                    .iter()
                    .any(|entry| entry.anchor == draft::CALL_BAND)
        });
        if up.noted && up.call.outcome.is_none() || !wanted || up.call.id.is_empty() {
            return;
        }
        if archive.in_batch() {
            return;
        }
        let Call {
            id, began, from_me, ..
        } = &up.call;
        match calls::note(archive.plugin_data(), chat, id, *began, *from_me) {
            Ok(()) => {
                up.noted = true;
                self.shared.tell(News::CallUp {
                    generation: up.call.generation,
                    call: CallRef {
                        account: self.account.clone(),
                        chat: chat.clone(),
                        call: id.clone(),
                    },
                });
                self.show_call(archive, chat, id);
            }
            Err(error) => log::warn!("a call could not be noted for plugins: {}", error.code),
        }
    }

    fn tell_active(&self, archive: &Archive, up: &mut Up) {
        self.note(archive, up);
        for plugin in &up.hears {
            if up.told.contains(plugin) || self.shared.engine.status(plugin).is_none() {
                continue;
            }
            if let Some(live) = self.shared.live(plugin) {
                self.tell_call(&live, &up.call, true);
                up.told.insert(plugin.clone());
            }
        }
    }

    fn tell_call(&self, live: &Arc<Live>, call: &Call, active: bool) {
        let chat = self.shared.chat_of(&self.account, call);
        let event = Event::CallChanged(CallChanged {
            call: call.id.clone(),
            chat: chat.clone(),
            phase: match active {
                true => CallPhase::Active,
                false => CallPhase::Ended,
            },
            outcome: call.outcome.map(outcome),
            began_at: call.began * 1000,
            from_me: call.from_me,
            video: call.video,
            group: call.group,
            link: call.link,
            audio: active && self.shared.audio.has(call.generation, &live.id),
        });
        let Ok(payload) = serde_json::to_value(event) else {
            return;
        };
        let (shared, id) = (Arc::downgrade(&self.shared), live.id.clone());
        let (account, of) = (self.account.clone(), call.clone());
        let allowed: Allowed = Arc::new(move || {
            shared.upgrade().is_some_and(|shared| {
                shared
                    .live(&id)
                    .is_some_and(|live| shared.may_hear_call(&live, &account, &of).is_ok())
            })
        });
        let began = Some(lifecycle::began());
        let account = Some(self.account.clone());
        self.shared
            .engine
            .event_of(&live.id, chat, account, payload, began, allowed);
    }

    /// Hands the window what plugins drew for a call, for the message that
    /// stands for it now.
    pub(super) fn show_call(&self, archive: &Archive, chat: &str, call: &str) {
        let connection = archive.plugin_data();
        if let Ok(Some(calls::Known {
            entry: Some(entry), ..
        })) = calls::find(connection, chat, call)
        {
            self.stand_for(vec![StandsFor {
                chat: chat.to_owned(),
                entry,
                call: call.to_owned(),
            }]);
        }
        match trees::call_trees(connection, chat, call) {
            Ok(trees) => trees
                .into_iter()
                .for_each(|tree| self.loaded(archive, tree)),
            Err(error) => log::warn!("could not read what plugins drew for a call: {error}"),
        }
    }

    pub(super) fn stand_for(&self, calls: Vec<StandsFor>) {
        self.shared.tell(News::Calls {
            account: self.account.clone(),
            calls,
        });
    }
}

impl Shared {
    fn chat_of(&self, account: &str, call: &Call) -> Option<ChatRef> {
        Some(ChatRef {
            account: account.to_owned(),
            chat: call.chat.clone()?,
        })
    }

    /// None while the chat of the call is not known.
    fn call_facts(&self, account: &str, call: &Call) -> Option<Facts<'static>> {
        let chat_kind = match &call.chat {
            Some(chat) => {
                let known = self.link(account)?.chat(chat);
                Some(known.map_or_else(|| kind_of(chat), |known| known.kind))
            }
            None => None,
        };
        Some(Facts {
            chat_kind,
            ..Facts::default()
        })
    }

    fn may_hear_call(&self, live: &Live, account: &str, call: &Call) -> Result<(), Error> {
        self.may_of(live, Thing::Event(draft::CALL_CHANGED), account, call)
    }

    /// Ends the sound of the calls that are up for whoever may not listen to them
    /// by now.
    pub(in crate::plugins) fn hush(&self) {
        let calls = super::super::lock(&self.calls_up).clone();
        for (account, call) in &calls {
            for live in self.all_live() {
                if self.audio.has(call.generation, &live.id)
                    && self.may_listen(&live, account, call).is_err()
                {
                    self.audio.shut_out(call.generation, &live.id);
                }
            }
        }
    }

    pub(in crate::plugins) fn may_listen(
        &self,
        live: &Live,
        account: &str,
        call: &Call,
    ) -> Result<(), Error> {
        self.may_of(live, Thing::Call(CALLS_AUDIO), account, call)
    }

    fn may_of(
        &self,
        live: &Live,
        thing: Thing<'_>,
        account: &str,
        call: &Call,
    ) -> Result<(), Error> {
        match self.chat_of(account, call) {
            Some(chat) => self.allow_called(live, thing, &chat).map(drop),
            None => self.allow(live, thing, Place::Account(account)),
        }
    }

    /// What [`Self::allow_chat`] answers, also for someone who has no chat here
    /// yet: a first call makes none before it ends. Such a one is not locked, for
    /// that is said of a chat.
    pub(in crate::plugins) fn allow_called(
        &self,
        live: &Live,
        thing: Thing<'_>,
        chat: &ChatRef,
    ) -> Result<ChatFacts, Error> {
        let link = self.link(&chat.account);
        let Some(link) = link.filter(|link| link.is_ready() && link.chat(&chat.chat).is_none())
        else {
            return self.allow_chat(live, thing, chat);
        };
        let kind = kind_of(&chat.chat);
        if kind != ChatKind::Direct {
            return Err(out_of_scope());
        }
        // A privacy id whose number is not known can be that of a locked chat.
        let locked = chat.chat.ends_with("@lid") && link.locks_someone();
        let place = Place::Chat {
            account: &chat.account,
            chat: &chat.chat,
            locked,
        };
        self.allow(live, thing, place)?;
        Ok(ChatFacts { locked, kind })
    }

    /// The same for what a plugin keeps of a call. Nobody else without a chat is
    /// told apart from a locked one: only who is on the phone now.
    pub(in crate::plugins) fn allow_of_call(
        &self,
        live: &Live,
        thing: Thing<'_>,
        call: &CallRef,
    ) -> Result<(), Error> {
        let chat = super::super::chat_of_call(call);
        let up = super::super::lock(&self.calls_up);
        let up = up.get(&call.account);
        let is_up = up.is_some_and(|up| up.id == call.call && up.chat.as_ref() == Some(&call.chat));
        match is_up {
            true => self.allow_called(live, thing, &chat).map(drop),
            false => self.allow_chat(live, thing, &chat).map(drop),
        }
    }

    /// Whether the user read what it means to record a call, since they turned
    /// the plugin on; none while that could not be read.
    pub(in crate::plugins) fn may_record(&self, live: &Live) -> Option<bool> {
        let at = (live.id.clone(), ALLOWED.to_owned());
        if super::super::read(&self.gaps).is_lost(&at) {
            // It may only be that the database did not answer once.
            self.read_again(None);
            return None;
        }
        let allowed = super::super::read(&self.saved).get(&at) == Some(&true.into());
        Some(allowed)
    }

    /// They did, just now: known at once, or the next frame would ask again.
    pub(in crate::plugins) fn allow_recording(&self, plugin: &str) {
        let at = (plugin.to_owned(), ALLOWED.to_owned());
        super::super::write(&self.saved).insert(at, true.into());
        let plugin = plugin.to_owned();
        self.files()
            .run(move |files| files.set_setting(&plugin, ALLOWED, true.into()));
    }

    /// The plugins that are to hear a call in `chat`, in whichever account has
    /// it. Which one that is, is known once the call is reported: then who may
    /// not listen is shut out. Nobody hears one by link, for which it is empty:
    /// its event names no account, so its sound could not be asked for, and the
    /// mark would say that it is recorded.
    pub(in crate::plugins) fn listeners_of(&self, chat: &str) -> Vec<String> {
        if chat.is_empty() {
            return Vec::new();
        }
        let accounts: Vec<String> = super::super::read(&self.links).keys().cloned().collect();
        let listens = |live: &Live| {
            let setting = match &live.manifest.calls_audio {
                Some(Hears::While(setting)) => Some(setting.clone()),
                Some(Hears::WhileOn) if self.may_record(live) == Some(true) => None,
                Some(Hears::WhileOn) | None => return false,
            };
            accounts.iter().any(|account| {
                let of = ChatRef {
                    account: account.clone(),
                    chat: chat.to_owned(),
                };
                // The number behind a privacy id may be known by the time the call
                // is reported.
                let thing = Thing::Call(CALLS_AUDIO);
                let allowed = match chat.ends_with("@lid") {
                    false => self.allow_called(live, thing, &of).map(drop),
                    true => self.allow(live, thing, Place::Account(account)),
                };
                if allowed.is_err() {
                    return false;
                }
                let known = self.link(account).and_then(|link| link.chat(chat));
                let kind = known.map_or_else(|| kind_of(chat), |known| known.kind);
                let when = super::super::When {
                    setting: setting.clone(),
                    ..Default::default()
                };
                let facts = Facts {
                    chat_kind: Some(kind),
                    ..Facts::default()
                };
                self.holds(live, &when, &facts, Some(&of))
            })
        };
        let live = self.all_live();
        live.iter()
            .filter(|live| listens(live))
            .map(|live| live.id.clone())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn is_heard(&self, chat: &str) -> bool {
        !self.listeners_of(chat).is_empty()
    }

    /// A plugin that handled a `ready` hears of a call that is up once more.
    pub(in crate::plugins::host) fn call_again(&self, plugin: &str) {
        for link in super::super::read(&self.links).values() {
            let plugin = plugin.to_owned();
            link.send(Op::CallAgain { plugin });
        }
    }

    #[cfg(test)]
    pub(in crate::plugins) fn has_call_up(&self) -> bool {
        !super::super::lock(&self.calls_up).is_empty()
    }

    /// The call of this id that `account` has up.
    pub(in crate::plugins) fn call_up(&self, account: &str, call: &str) -> Result<Call, Error> {
        super::super::lock(&self.calls_up)
            .get(account)
            .filter(|up| up.id == call)
            .cloned()
            .ok_or_else(|| Error::new(code::GONE, "no such call is up"))
    }
}

fn outcome(status: CallStatus) -> CallOutcome {
    match status {
        CallStatus::Answered => CallOutcome::Answered,
        CallStatus::AnsweredElsewhere => CallOutcome::AnsweredElsewhere,
        CallStatus::Missed => CallOutcome::Missed,
        CallStatus::Declined => CallOutcome::Declined,
        CallStatus::DeclinedElsewhere => CallOutcome::DeclinedElsewhere,
        CallStatus::Busy => CallOutcome::Busy,
        CallStatus::Failed => CallOutcome::Failed,
        CallStatus::NoAnswer => CallOutcome::NoAnswer,
        CallStatus::ConnectionLost => CallOutcome::ConnectionLost,
    }
}
