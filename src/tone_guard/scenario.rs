//! Parlo (fork): a chat's own communication scenario (#107). The tone a
//! message needs depends on who reads it (a client, a supplier, the team,
//! the family), so a chat can have a scenario of its own, set from the chat
//! list's menu. It replaces the global scenario of Settings for that chat,
//! never adds to it, and is compiled into the classifier's questions like the
//! global one, kept with the digest of the scenario and classifier it was made for.
//!
//! A scenario has no effect by itself: the chat must be guarded (the guard
//! on, and every chat or this one turned on). The scenarios are kept in the
//! account's encrypted archive.

use std::collections::HashMap;

use super::{Compiled, Settings, source_digest};
use crate::model::ChatId;

/// A chat's own scenario.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatScenario {
    /// The scenario, as we wrote it.
    pub text: String,
    /// The classifier's questions made from it, `None` until they are made.
    /// Editing the text drops them: the chat waits for the new ones.
    pub compiled: Option<Compiled>,
}

impl ChatScenario {
    /// The digest it compiles under with the classifier in `settings`.
    pub fn source(&self, settings: &Settings) -> String {
        source_digest(&self.text, &settings.classifier_model())
    }

    /// Whether the compiled questions were made for this text and the
    /// classifier in Settings now.
    pub fn up_to_date(&self, settings: &Settings) -> bool {
        self.compiled
            .as_ref()
            .is_some_and(|compiled| compiled.source == self.source(settings))
    }
}

/// Which scenario a compilation is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The global scenario of Settings.
    Global,
    /// A chat's own scenario, in the account that asked.
    Chat(ChatId),
}

/// Where a chat scenario's compilation stands, in the window only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatCompiling {
    Running,
    /// The last compilation failed, with why.
    Failed(String),
}

/// The scenario a chat's texts are checked against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Judge<'a> {
    /// The global scenario's questions.
    Global(&'a Compiled),
    /// The chat's own scenario, with its questions once compiled (even for
    /// an older classifier, while newer ones are made). The global ones
    /// never stand in for them.
    Chat {
        scenario: &'a str,
        compiled: Option<&'a Compiled>,
    },
    /// No questions at all: the guard has nothing to check against.
    Nothing,
}

/// What a chat's texts are checked against: its own scenario when it has
/// one, else the global questions.
pub fn judge<'a>(settings: &'a Settings, own: Option<&'a ChatScenario>) -> Judge<'a> {
    match own {
        Some(own) => Judge::Chat {
            scenario: &own.text,
            compiled: own.compiled.as_ref(),
        },
        None => settings.compiled().map_or(Judge::Nothing, Judge::Global),
    }
}

/// Questions already compiled for `source`, the global ones or another
/// chat's, so that a scenario some chat already has is not compiled again.
pub fn cached(
    settings: &Settings,
    scenarios: &HashMap<ChatId, ChatScenario>,
    source: &str,
) -> Option<Compiled> {
    settings
        .compiled
        .iter()
        .chain(scenarios.values().filter_map(|own| own.compiled.as_ref()))
        .find(|compiled| compiled.source == source)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::super::{DEFAULT_CLASSIFIER, decisions};
    use super::*;

    /// Questions compiled for `scenario`, told apart by it.
    fn compiled(scenario: &str, source: String, at: i64) -> Compiled {
        Compiled {
            questions: decisions::parse_compiled(decisions::SAMPLE).unwrap(),
            scenario: scenario.into(),
            model: DEFAULT_CLASSIFIER.into(),
            source,
            at,
            legacy_prompt: String::new(),
        }
    }

    fn settings() -> Settings {
        let mut settings = Settings {
            enabled: true,
            scenario: "formal".into(),
            ..Settings::default()
        };
        settings.compiled = Some(compiled("formal", settings.source(), 1));
        settings
    }

    fn own(text: &str, settings: &Settings, made: bool) -> ChatScenario {
        let mut own = ChatScenario {
            text: text.into(),
            compiled: None,
        };
        if made {
            own.compiled = Some(compiled(text, own.source(settings), 2));
        }
        own
    }

    fn scenario_of(judge: Judge<'_>) -> Option<&str> {
        match judge {
            Judge::Global(compiled) => Some(&compiled.scenario),
            Judge::Chat { compiled, .. } => compiled.map(|compiled| compiled.scenario.as_str()),
            Judge::Nothing => None,
        }
    }

    #[test]
    fn without_a_scenario_of_its_own_a_chat_uses_the_global_questions() {
        let settings = settings();
        assert!(matches!(judge(&settings, None), Judge::Global(_)));
        assert_eq!(scenario_of(judge(&settings, None)), Some("formal"));
        let mut none = settings.clone();
        none.compiled = None;
        assert_eq!(judge(&none, None), Judge::Nothing);
    }

    #[test]
    fn a_scenario_of_its_own_replaces_the_global_one() {
        let settings = settings();
        let own = own("casual", &settings, true);
        let judged = judge(&settings, Some(&own));
        assert!(matches!(
            judged,
            Judge::Chat {
                scenario: "casual",
                compiled: Some(_)
            }
        ));
        assert_eq!(scenario_of(judged), Some("casual"));
        // Not compiled yet: the global questions never stand in.
        let pending = ChatScenario {
            compiled: None,
            ..own
        };
        assert_eq!(
            judge(&settings, Some(&pending)),
            Judge::Chat {
                scenario: "casual",
                compiled: None
            }
        );
    }

    #[test]
    fn questions_are_cached_by_scenario_and_classifier() {
        let mut settings = settings();
        let mut scenarios = HashMap::new();
        scenarios.insert("a".to_owned(), own("casual", &settings, true));
        let casual = own("casual", &settings, false);
        assert_eq!(
            cached(&settings, &scenarios, &casual.source(&settings)).map(|c| c.scenario),
            Some("casual".into()),
            "another chat with the same scenario compiled it"
        );
        let formal = own("formal", &settings, false);
        assert_eq!(
            cached(&settings, &scenarios, &formal.source(&settings)).map(|c| c.scenario),
            Some("formal".into()),
            "the global scenario's questions serve it too"
        );
        let edited = own("casual, short", &settings, false);
        assert!(cached(&settings, &scenarios, &edited.source(&settings)).is_none());
        assert!(scenarios["a"].up_to_date(&settings));
        // Another classifier makes every set of questions stale.
        settings.classifier_model = "other".into();
        assert!(!scenarios["a"].up_to_date(&settings));
        assert!(cached(&settings, &scenarios, &casual.source(&settings)).is_none());
    }
}
