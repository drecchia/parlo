//! The window's copy of an account's held texts ([`super::Held`]), in the
//! order they were sent, with each blocked text's rewrite while one is asked
//! for or shown. The archive keeps the texts; rewrites live here only.
//! It also keeps the account's chat scenarios ([`super::scenario`]) once
//! read, and the texts waiting before they can be asked about.

use std::collections::HashMap;

use super::scenario::{ChatCompiling, ChatScenario};
use super::{Held, Status};
use crate::model::ChatId;

/// A blocked text's rewrite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rewrite {
    Asking,
    Ready(String),
    Failed(String),
}

/// An account's held texts, in `Account::tone_guard`.
#[derive(Debug, Default)]
pub struct State {
    /// Whether the archive's held texts were asked for.
    requested: bool,
    held: Vec<Held>,
    rewrites: HashMap<String, Rewrite>,
    /// Makes held ids unique within a run.
    serial: u64,
    /// Whether the archive's answer arrived: until then a chat's own
    /// scenario is unknown, so nothing is asked about.
    loaded: bool,
    /// The chats' own scenarios.
    scenarios: HashMap<ChatId, ChatScenario>,
    /// The chat scenarios being compiled, or whose compilation failed.
    compiling: HashMap<ChatId, ChatCompiling>,
    /// Held texts not asked about yet, waiting for the archive or for their
    /// chat's scenario to compile; true for one interrupted by a restart.
    waiting: Vec<(String, bool)>,
    /// The scenario editor, while it is open.
    pub editor: Option<Editor>,
}

/// The chat scenario editor's state.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Editor {
    pub chat: ChatId,
    /// The text being written.
    pub text: String,
    /// Asking whether to remove the chat's scenario, instead of editing it.
    pub confirm_remove: bool,
    /// The field takes the focus on the next frame.
    pub focus: bool,
}

impl State {
    /// True once: the first caller asks the archive.
    pub fn ask_load(&mut self) -> bool {
        !std::mem::replace(&mut self.requested, true)
    }

    /// Whether the archive's held texts were asked for.
    pub fn requested(&self) -> bool {
        self.requested
    }

    /// The next serial for [`super::new_id`].
    pub fn next_serial(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    /// Whether the archive's held texts and scenarios arrived.
    pub fn loaded(&self) -> bool {
        self.loaded
    }

    /// Takes in the archive's chat scenarios, once.
    pub fn load_scenarios(&mut self, scenarios: Vec<(ChatId, ChatScenario)>) {
        self.loaded = true;
        for (chat, scenario) in scenarios {
            self.scenarios.entry(chat).or_insert(scenario);
        }
    }

    pub fn scenario(&self, chat: &str) -> Option<&ChatScenario> {
        self.scenarios.get(chat)
    }

    pub fn scenarios(&self) -> &HashMap<ChatId, ChatScenario> {
        &self.scenarios
    }

    /// Sets a chat's own scenario, or removes it with `None`; its
    /// compilation's state goes with the old one.
    pub fn set_scenario(&mut self, chat: &str, scenario: Option<ChatScenario>) {
        self.compiling.remove(chat);
        match scenario {
            Some(scenario) => self.scenarios.insert(chat.to_owned(), scenario),
            None => self.scenarios.remove(chat),
        };
    }

    /// Mutable access to a chat's scenario, for its compiled questions.
    pub fn scenario_mut(&mut self, chat: &str) -> Option<&mut ChatScenario> {
        self.scenarios.get_mut(chat)
    }

    pub fn compiling(&self, chat: &str) -> Option<&ChatCompiling> {
        self.compiling.get(chat)
    }

    pub fn set_compiling(&mut self, chat: &str, state: Option<ChatCompiling>) {
        match state {
            Some(state) => self.compiling.insert(chat.to_owned(), state),
            None => self.compiling.remove(chat),
        };
    }

    /// Puts a held text aside until it can be asked about.
    pub fn wait(&mut self, id: &str, interrupted: bool) {
        if !self.waiting.iter().any(|(known, _)| known == id) {
            self.waiting.push((id.to_owned(), interrupted));
        }
    }

    /// Whether texts wait, for the archive or for questions.
    pub fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Takes every waiting text out, to be looked at again.
    pub fn take_waiting(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.waiting)
    }

    /// Adds the archive's texts that are not here already, keeping the order
    /// they were sent in. Returns those still checking, to be asked again.
    pub fn load(&mut self, stored: Vec<Held>) -> Vec<Held> {
        let mut again = Vec::new();
        for held in stored {
            if self.held.iter().any(|known| known.id == held.id) {
                continue;
            }
            if held.status == Status::Checking {
                again.push(held.clone());
            }
            self.held.push(held);
        }
        self.held.sort_by_key(|held| held.at);
        again
    }

    pub fn hold(&mut self, held: Held) {
        self.held.push(held);
    }

    pub fn get(&self, id: &str) -> Option<&Held> {
        self.held.iter().find(|held| held.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Held> {
        self.held.iter_mut().find(|held| held.id == id)
    }

    /// A chat's held texts, oldest first.
    pub fn of_chat<'a>(&'a self, chat: &'a str) -> impl Iterator<Item = &'a Held> + 'a {
        self.held.iter().filter(move |held| held.chat == chat)
    }

    /// Marks a text blocked. False when it is gone.
    pub fn block(&mut self, id: &str, reason: Option<String>) -> bool {
        match self.held.iter_mut().find(|held| held.id == id) {
            Some(held) => {
                held.status = Status::Blocked(reason);
                true
            }
            None => false,
        }
    }

    /// Marks a text approved, to go out once no older text of its chat is
    /// still being checked. False when it is gone.
    pub fn approve(&mut self, id: &str) -> bool {
        match self.held.iter_mut().find(|held| held.id == id) {
            Some(held) => {
                held.status = Status::Approved;
                true
            }
            None => false,
        }
    }

    /// Takes out the approved texts of `chat` that may go now, oldest first:
    /// those with no older text of the chat still being checked. Blocked
    /// texts hold nothing back.
    pub fn take_ready(&mut self, chat: &str) -> Vec<Held> {
        let mut ready = Vec::new();
        while let Some(at) = self
            .held
            .iter()
            .position(|held| held.chat == chat && !matches!(held.status, Status::Blocked(_)))
            .filter(|at| self.held[*at].status == Status::Approved)
        {
            let held = self.held.remove(at);
            self.rewrites.remove(&held.id);
            ready.push(held);
        }
        ready
    }

    /// Drops a chat's texts, once the chat is deleted or cleared (the
    /// archive drops its own copy).
    pub fn forget_chat(&mut self, chat: &str) {
        let held = &self.held;
        self.waiting.retain(|(id, _)| {
            held.iter()
                .any(|known| &known.id == id && known.chat != chat)
        });
        let rewrites = &mut self.rewrites;
        self.held.retain(|held| {
            let keep = held.chat != chat;
            if !keep {
                rewrites.remove(&held.id);
            }
            keep
        });
    }

    /// Takes a text out, with its rewrite.
    pub fn take(&mut self, id: &str) -> Option<Held> {
        self.rewrites.remove(id);
        self.waiting.retain(|(known, _)| known != id);
        let at = self.held.iter().position(|held| held.id == id)?;
        Some(self.held.remove(at))
    }

    pub fn rewrite(&self, id: &str) -> Option<&Rewrite> {
        self.rewrites.get(id)
    }

    /// Sets a blocked text's rewrite; nothing for a text that is gone.
    pub fn set_rewrite(&mut self, id: &str, rewrite: Option<Rewrite>) {
        if self.get(id).is_none() {
            return;
        }
        match rewrite {
            Some(rewrite) => self.rewrites.insert(id.to_owned(), rewrite),
            None => self.rewrites.remove(id),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(id: &str, at: i64, status: Status) -> Held {
        Held {
            id: id.into(),
            chat: "c".into(),
            text: "t".into(),
            quoting: None,
            mentions: Vec::new(),
            editing: None,
            preview: None,
            status,
            at,
            scenario: None,
        }
    }

    #[test]
    fn approved_texts_wait_for_older_ones_still_checking() {
        let mut state = State::default();
        state.hold(held("a", 10, Status::Checking));
        state.hold(held("b", 20, Status::Checking));
        state.hold(held("c", 30, Status::Checking));
        assert!(state.approve("b"));
        assert!(state.take_ready("c").is_empty(), "a is still checking");
        assert!(state.block("a", None));
        let ready: Vec<_> = state.take_ready("c").into_iter().map(|h| h.id).collect();
        assert_eq!(ready, ["b"], "a blocked text holds nothing back");
        assert!(state.approve("c"));
        let ready: Vec<_> = state.take_ready("c").into_iter().map(|h| h.id).collect();
        assert_eq!(ready, ["c"]);
        state.forget_chat("c");
        assert_eq!(state.of_chat("c").count(), 0);
    }

    #[test]
    fn loading_merges_in_order_and_returns_what_was_still_checking() {
        let mut state = State::default();
        assert!(state.ask_load());
        assert!(!state.ask_load());
        state.hold(held("new", 30, Status::Checking));
        let again = state.load(vec![
            held("old", 10, Status::Blocked(None)),
            held("mid", 20, Status::Checking),
            held("new", 30, Status::Checking),
        ]);
        assert_eq!(again, vec![held("mid", 20, Status::Checking)]);
        let ids: Vec<_> = state.of_chat("c").map(|held| held.id.as_str()).collect();
        assert_eq!(ids, ["old", "mid", "new"]);
    }

    #[test]
    fn a_rewrite_goes_with_its_text() {
        let mut state = State::default();
        state.set_rewrite("x", Some(Rewrite::Asking));
        assert_eq!(state.rewrite("x"), None, "nothing for a text not held");
        state.hold(held("x", 1, Status::Checking));
        assert!(state.block("x", Some("rude".into())));
        state.set_rewrite("x", Some(Rewrite::Ready("hi".into())));
        assert_eq!(state.rewrite("x"), Some(&Rewrite::Ready("hi".into())));
        assert!(state.take("x").is_some());
        assert_eq!(state.rewrite("x"), None);
        assert!(!state.block("x", None));
    }

    #[test]
    fn scenarios_load_once_and_waiting_texts_go_with_their_chat() {
        let mut state = State::default();
        let own = |text: &str| ChatScenario {
            text: text.into(),
            compiled: None,
        };
        assert!(!state.loaded());
        // Set before the archive answered: the newer one stays.
        state.set_scenario("c", Some(own("new")));
        state.load_scenarios(vec![("c".into(), own("old")), ("d".into(), own("d"))]);
        assert!(state.loaded());
        assert_eq!(state.scenario("c").map(|s| s.text.as_str()), Some("new"));
        state.set_compiling("d", Some(ChatCompiling::Running));
        state.set_scenario("d", None);
        assert!(state.scenario("d").is_none());
        assert!(
            state.compiling("d").is_none(),
            "its compilation went with it"
        );

        state.hold(held("x", 1, Status::Checking));
        state.wait("x", false);
        state.wait("x", false);
        assert_eq!(state.take_waiting(), vec![("x".to_owned(), false)]);
        state.wait("x", true);
        state.forget_chat("c");
        assert!(state.take_waiting().is_empty());
    }
}
