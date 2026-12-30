//! Translations asked for and not answered yet: the message bands, and the
//! text of a chat that waits to go out. Ported from
//! `src/translation/window.rs`; the bands already answered are the host's.

use std::collections::{HashMap, HashSet};

use parlo_plugin_types::MessageRef;
use serde::{Deserialize, Serialize};

use super::{Answer, digest, same_language};

/// Where a translation stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Pending,
    Done(Answer),
    /// An error for [`super::i18n::error_label`].
    Failed(String),
}

/// A message's translation, as the band under it shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Band {
    pub target: String,
    /// [`digest`] of the text translated.
    pub source: String,
    pub status: Status,
    /// Chosen in the message's menu: shown even when nothing changed.
    pub asked: bool,
}

/// The bands waiting for an answer. Lost with the instance, like the
/// requests they wait for.
#[derive(Debug, Default)]
pub struct State {
    bands: HashMap<MessageRef, Band>,
    /// Hidden by the user and not translated again since.
    hidden: HashSet<MessageRef>,
}

impl State {
    /// A translation was asked for: the band to draw, or `None` when the
    /// same one is under way. One asked in the menu is made again over an
    /// automatic one, which may only have been classified.
    pub fn start(
        &mut self,
        message: MessageRef,
        text: &str,
        target: &str,
        asked: bool,
    ) -> Option<&Band> {
        let source = digest(text);
        if let Some(band) = self.bands.get(&message)
            && band.source == source
            && same_language(&band.target, target)
            && (band.asked || !asked)
        {
            return None;
        }
        self.hidden.remove(&message);
        let band = Band {
            target: target.to_owned(),
            source,
            status: Status::Pending,
            asked,
        };
        Some(self.bands.entry(message).insert_entry(band).into_mut())
    }

    /// A message's translation finished or failed: the band to draw, or
    /// `None` for an answer no longer waited for: another target or text, a
    /// band hidden meanwhile, or an automatic one while the one asked in the
    /// menu is on its way.
    pub fn finish(
        &mut self,
        message: &MessageRef,
        target: &str,
        source: &str,
        asked: bool,
        result: Result<Answer, String>,
    ) -> Option<Band> {
        let mut band = self.take(message, |band| {
            band.source == source && same_language(&band.target, target) && (asked || !band.asked)
        })?;
        band.status = match result {
            Ok(answer) => Status::Done(answer),
            Err(error) => Status::Failed(error),
        };
        Some(band)
    }

    /// Hides a message's band: an answer on its way is kept in the record
    /// but no longer drawn.
    pub fn hide(&mut self, message: &MessageRef) {
        self.bands.remove(message);
        self.hidden.insert(message.clone());
    }

    pub fn is_hidden(&self, message: &MessageRef) -> bool {
        self.hidden.contains(message)
    }

    /// A message's automatic translation was dropped before its request.
    /// True when its waiting band goes, so that it is asked again once the
    /// message shows; one asked in the menu meanwhile stays.
    pub fn dropped(&mut self, message: &MessageRef) -> bool {
        self.take(message, |band| !band.asked).is_some()
    }

    fn take(&mut self, message: &MessageRef, matches: impl Fn(&Band) -> bool) -> Option<Band> {
        self.bands
            .get(message)
            .is_some_and(matches)
            .then(|| self.bands.remove(message))
            .flatten()
    }
}

/// Text we typed in a chat translated automatically, waiting to go out. A
/// record of the chat keeps it, one at most: the instance may end while it
/// waits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outgoing {
    /// The host's record of the send, which holds its quote, edit and files.
    pub ticket: String,
    /// Numbers the try, so a late answer to an earlier one is dropped.
    pub serial: u64,
    pub original: String,
    /// The people mentioned in it, by id.
    pub mentions: Vec<String>,
    /// The contact's language.
    pub target: String,
    pub status: Status,
}

impl Outgoing {
    /// The text is being translated again; its new serial.
    pub fn retry(&mut self) -> u64 {
        self.serial += 1;
        self.status = Status::Pending;
        self.serial
    }

    /// The translation of a try; false when it is not the current one's.
    pub fn settle(&mut self, ticket: &str, serial: u64, result: Result<Answer, String>) -> bool {
        if self.ticket != ticket || self.serial != serial {
            return false;
        }
        self.status = match result {
            Ok(answer) => Status::Done(answer),
            Err(error) => Status::Failed(error),
        };
        true
    }

    /// For a record read by a new instance: the try under way ended with
    /// the last one, and only the user starts another.
    pub fn stopped(&mut self) {
        if self.status == Status::Pending {
            self.status = Status::Failed(super::STOPPED.to_owned());
        }
    }
}

/// Whether text going out may be sent without a click: only a translation
/// that came back, with the preview turned off. Text already in the
/// contact's language, a failure or a wait always waits for the reader.
pub fn sends_without_approval(status: &Status, preview: bool) -> bool {
    !preview && matches!(status, Status::Done(Answer::Text(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str) -> MessageRef {
        MessageRef {
            account: "1".into(),
            chat: "c".into(),
            id: id.into(),
        }
    }

    fn text(text: &str) -> Result<Answer, String> {
        Ok(Answer::Text(text.into()))
    }

    #[test]
    fn a_band_follows_its_request_and_its_text() {
        let mut state = State::default();
        let m = message("m");
        assert!(state.start(m.clone(), "olá", "English", false).is_some());
        // The same request twice is sent once.
        assert!(state.start(m.clone(), "olá", "English", false).is_none());
        // One asked for is made again, without the classifier.
        assert!(state.start(m.clone(), "olá", "English", true).is_some());
        assert!(state.start(m.clone(), "olá", "English", true).is_none());
        assert!(state.start(m.clone(), "olá", "English", false).is_none());
        // Another account's message of the same id is another one.
        let other = MessageRef {
            account: "2".into(),
            ..m.clone()
        };
        assert!(state.start(other, "olá", "English", false).is_some());
        let band = state
            .finish(&m, "english", &digest("olá"), true, text("hi"))
            .expect("waited for");
        assert_eq!(band.status, Status::Done(Answer::Text("hi".into())));
        assert!(band.asked);
        // Once answered, it may be asked again.
        assert!(state.start(m, "olá", "English", true).is_some());
    }

    #[test]
    fn a_late_answer_for_another_target_or_text_is_dropped() {
        let mut state = State::default();
        let m = message("m");
        state.start(m.clone(), "olá", "English", true);
        state.start(m.clone(), "olá", "French", true);
        let late = Err("late".to_owned());
        assert_eq!(
            state.finish(&m, "English", &digest("olá"), true, late.clone()),
            None
        );
        assert_eq!(
            state.finish(&m, "French", &digest("olá!"), true, late),
            None
        );
        let band = state.finish(&m, "French", &digest("olá"), true, Err("timeout".into()));
        assert_eq!(
            band.map(|band| band.status),
            Some(Status::Failed("timeout".into()))
        );
    }

    #[test]
    fn an_automatic_answer_never_takes_the_place_of_the_one_asked_for() {
        let mut state = State::default();
        let m = message("m");
        state.start(m.clone(), "olá", "English", false);
        state.start(m.clone(), "olá", "English", true);
        // The classifier said it is English already; the menu's request
        // still gets its translation.
        let source = digest("olá");
        assert_eq!(
            state.finish(&m, "English", &source, false, Ok(Answer::Same)),
            None
        );
        // Neither does its removal from a full queue.
        assert!(!state.dropped(&m));
        assert!(
            state
                .finish(&m, "English", &source, true, text("hi"))
                .is_some()
        );
    }

    #[test]
    fn a_band_hidden_or_dropped_while_it_waits_is_not_drawn() {
        let mut state = State::default();
        let m = message("m");
        state.start(m.clone(), "olá", "English", true);
        state.hide(&m);
        let source = digest("olá");
        assert_eq!(state.finish(&m, "English", &source, true, text("hi")), None);
        state.start(m.clone(), "olá", "English", false);
        assert!(state.dropped(&m));
        assert!(state.start(m, "olá", "English", false).is_some());
    }

    fn typed() -> Outgoing {
        Outgoing {
            ticket: "t1".into(),
            serial: 1,
            original: "oi".into(),
            mentions: Vec::new(),
            target: "English".into(),
            status: Status::Pending,
        }
    }

    #[test]
    fn only_the_latest_try_of_text_going_out_settles() {
        let mut held = typed();
        let first = held.serial;
        let second = held.retry();
        assert_ne!(first, second);
        assert!(!held.settle("t1", first, text("hi")));
        // A try of a text sent before, numbered the same.
        assert!(!held.settle("t0", second, text("hi")));
        assert_eq!(held.status, Status::Pending);
        assert!(held.settle("t1", second, Err("down".into())));
        assert_eq!(held.status, Status::Failed("down".into()));
        assert_eq!(held.original, "oi");
    }

    #[test]
    fn text_held_outlives_the_instance_that_translated_it() {
        let read = |held: &Outgoing| -> Outgoing {
            serde_json::from_str(&serde_json::to_string(held).expect("writes")).expect("reads")
        };
        let mut held = read(&typed());
        held.stopped();
        assert_eq!(held.status, Status::Failed(crate::STOPPED.into()));
        // A translation that came back is not lost with the instance.
        let mut held = typed();
        held.settle("t1", 1, text("hi"));
        let mut again = read(&held);
        again.stopped();
        assert_eq!(again, held);
    }

    #[test]
    fn nothing_but_a_translation_goes_out_without_a_click() {
        let statuses = [
            Status::Pending,
            Status::Failed("down".into()),
            Status::Done(Answer::Same),
            Status::Done(Answer::Text("hi".into())),
        ];
        for status in &statuses {
            assert!(!sends_without_approval(status, true), "{status:?}");
        }
        for status in &statuses[..3] {
            assert!(!sends_without_approval(status, false), "{status:?}");
        }
        assert!(sends_without_approval(&statuses[3], false));
    }
}
