//! A chat's own communication scenario, and which questions a text is
//! checked against. The tone a message needs depends on who reads it, so a
//! chat can have a scenario of its own. It replaces the global one for that
//! chat, never adds to it, and is compiled into the classifier's questions
//! like the global one.
//!
//! A scenario has no effect by itself: the chat must be guarded.

use serde::{Deserialize, Serialize};

use super::{
    CHAT_NOT_COMPILED, Compiled, EMPTY_SCENARIO, MAX_SCENARIO_CHARS, NOT_COMPILED,
    SCENARIO_TOO_LONG, Settings, source_digest,
};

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

/// A compilation that failed, kept so that it is not tried again on each
/// send: every attempt is a paid request. It counts only for the scenario and
/// classifier it was tried with; a save forgets it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// [`source_digest`] of what did not compile.
    pub source: String,
    pub error: String,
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

/// Questions already compiled for `source`, the global ones or, in `known`,
/// another chat's, so that a scenario some chat already has is not compiled
/// again.
pub fn cached<'a>(
    settings: &'a Settings,
    known: impl IntoIterator<Item = &'a Compiled>,
    source: &str,
) -> Option<Compiled> {
    settings
        .compiled
        .iter()
        .chain(known)
        .find(|compiled| compiled.source == source)
        .cloned()
}

/// What a text sent in a guarded chat meets before it is checked.
#[derive(Clone, Debug, PartialEq)]
pub enum Readiness<'a> {
    /// Checked with these questions; `own` is the chat's scenario they were
    /// made from, `None` for the global one.
    Check {
        own: Option<&'a str>,
        compiled: &'a Compiled,
    },
    /// Held until its questions compile.
    Wait,
    /// It cannot be judged, and why ([`crate::findings::unjudged`]).
    Unjudged(String),
    /// No scenario at all: the guard is inactive, and Settings says so.
    Inactive,
}

/// Where a text of a guarded chat stands. `failed` is the last compilation
/// that failed for the scenario the chat uses.
pub fn readiness<'a>(
    settings: &'a Settings,
    own: Option<&'a ChatScenario>,
    failed: Option<&Failure>,
) -> Readiness<'a> {
    let (source, context) = match judge(settings, own) {
        Judge::Global(compiled) => {
            return Readiness::Check {
                own: None,
                compiled,
            };
        }
        Judge::Chat {
            scenario,
            compiled: Some(compiled),
        } => {
            return Readiness::Check {
                own: Some(scenario),
                compiled,
            };
        }
        Judge::Chat { scenario, .. } => (
            source_digest(scenario, &settings.classifier_model()),
            CHAT_NOT_COMPILED,
        ),
        Judge::Nothing if settings.scenario.trim().is_empty() => {
            return Readiness::Inactive;
        }
        Judge::Nothing => (settings.source(), NOT_COMPILED),
    };
    match failed.filter(|failed| failed.source == source) {
        Some(failed) => Readiness::Unjudged(format!("{context}: {}", failed.error)),
        // Failing open, a text does not wait for questions.
        None if settings.fail_open => Readiness::Unjudged(context.to_owned()),
        None => Readiness::Wait,
    }
}

/// Whether to compile the chat's own scenario, or the global one without
/// `own`: its questions are missing, or were made for another scenario or
/// classifier, and that has not failed already.
pub fn to_compile(
    settings: &Settings,
    own: Option<&ChatScenario>,
    failed: Option<&Failure>,
) -> bool {
    let (scenario, up_to_date, source) = match own {
        Some(own) => (&own.text, own.up_to_date(settings), own.source(settings)),
        None => (&settings.scenario, settings.up_to_date(), settings.source()),
    };
    settings.enabled
        && !up_to_date
        && !scenario.trim().is_empty()
        && failed.is_none_or(|failed| failed.source != source)
}

/// What saving a chat's scenario does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved {
    /// Emptied: the chat uses the global scenario again.
    Removed,
    /// The same text: nothing to keep. It compiles again only when stale, or
    /// after a failure, which a save forgets.
    Unchanged,
    /// To keep. Without questions, to compile.
    New(ChatScenario),
}

/// Saves `text` as a chat's scenario, which was `before`. One among `known`,
/// or in Settings, takes those questions without a request.
pub fn save<'a>(
    settings: &'a Settings,
    known: impl IntoIterator<Item = &'a Compiled>,
    before: Option<&str>,
    text: &str,
) -> Result<Saved, &'static str> {
    let text = checked(text)?;
    if text.is_empty() {
        return Ok(Saved::Removed);
    }
    if before == Some(text) {
        return Ok(Saved::Unchanged);
    }
    let mut own = ChatScenario {
        text: text.to_owned(),
        compiled: None,
    };
    own.compiled = cached(settings, known, &own.source(settings));
    Ok(Saved::New(own))
}

/// Saves the global scenario. The questions in use stay until new ones are
/// made, also when it is emptied, which the error says.
pub fn save_global(settings: &mut Settings, text: &str) -> Result<(), &'static str> {
    let text = checked(text)?;
    settings.scenario = text.to_owned();
    if text.is_empty() {
        return Err(EMPTY_SCENARIO);
    }
    Ok(())
}

fn checked(text: &str) -> Result<&str, &'static str> {
    let text = text.trim();
    if text.chars().count() > MAX_SCENARIO_CHARS {
        return Err(SCENARIO_TOO_LONG);
    }
    Ok(text)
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
        let known = own("casual", &settings, true);
        let cached = |settings: &Settings, text: &str| {
            let source = own(text, settings, false).source(settings);
            cached(settings, &known.compiled, &source).map(|compiled| compiled.scenario)
        };
        assert_eq!(
            cached(&settings, "casual").as_deref(),
            Some("casual"),
            "another chat with the same scenario compiled it"
        );
        assert_eq!(
            cached(&settings, "formal").as_deref(),
            Some("formal"),
            "the global scenario's questions serve it too"
        );
        assert_eq!(cached(&settings, "casual, short"), None);
        assert!(known.up_to_date(&settings));
        // Another classifier makes every set of questions stale.
        settings.classifier_model = "other".into();
        assert!(!known.up_to_date(&settings));
        assert_eq!(cached(&settings, "casual"), None);
    }

    fn failure(source: String) -> Failure {
        Failure {
            source,
            error: "boom".into(),
        }
    }

    #[test]
    fn a_text_waits_for_its_questions_and_never_goes_in_silence() {
        let settings = settings();
        assert!(matches!(
            readiness(&settings, None, None),
            Readiness::Check { own: None, .. }
        ));
        let mut new = settings.clone();
        new.compiled = None;
        assert_eq!(readiness(&new, None, None), Readiness::Wait);
        let failed = failure(new.source());
        assert_eq!(
            readiness(&new, None, Some(&failed)),
            Readiness::Unjudged(format!("{NOT_COMPILED}: boom"))
        );
        // Failing open it does not wait, and still is not judged.
        new.fail_open = true;
        assert_eq!(
            readiness(&new, None, None),
            Readiness::Unjudged(NOT_COMPILED.into())
        );
    }

    #[test]
    fn a_chats_scenario_waits_for_its_own_questions() {
        let settings = settings();
        let pending = own("casual", &settings, false);
        assert_eq!(readiness(&settings, Some(&pending), None), Readiness::Wait);
        let failed = failure(pending.source(&settings));
        assert_eq!(
            readiness(&settings, Some(&pending), Some(&failed)),
            Readiness::Unjudged(format!("{CHAT_NOT_COMPILED}: boom"))
        );
        let made = own("casual", &settings, true);
        assert!(matches!(
            readiness(&settings, Some(&made), None),
            Readiness::Check {
                own: Some("casual"),
                ..
            }
        ));
    }

    #[test]
    fn without_any_scenario_the_guard_is_inactive() {
        let settings = Settings {
            enabled: true,
            ..Settings::default()
        };
        assert_eq!(readiness(&settings, None, None), Readiness::Inactive);
    }

    #[test]
    fn a_failed_compilation_is_not_tried_again_until_something_changes() {
        let mut settings = settings();
        assert!(!to_compile(&settings, None, None), "up to date");
        settings.scenario = "formal e amistoso".into();
        assert!(to_compile(&settings, None, None));
        let failed = failure(settings.source());
        assert!(!to_compile(&settings, None, Some(&failed)));
        // The questions in use stay meanwhile.
        assert!(matches!(
            readiness(&settings, None, Some(&failed)),
            Readiness::Check { .. }
        ));
        settings.classifier_model = "other".into();
        assert!(to_compile(&settings, None, Some(&failed)));
        // A new classifier makes a chat's questions stale too.
        let made = own("casual", &self::settings(), true);
        assert!(to_compile(&settings, Some(&made), None));
        settings.enabled = false;
        assert!(!to_compile(&settings, Some(&made), None));
    }

    #[test]
    fn saving_a_chats_scenario_reuses_known_questions_and_drops_old_ones() {
        let settings = settings();
        let before = own("casual", &settings, true);
        let save = |text: &str| save(&settings, &before.compiled, Some("casual"), text);
        assert_eq!(save(" casual "), Ok(Saved::Unchanged));
        assert_eq!(save("  "), Ok(Saved::Removed));
        let Ok(Saved::New(edited)) = save("casual, short") else {
            panic!("a new scenario")
        };
        assert!(edited.compiled.is_none(), "the older questions go");
        let Ok(Saved::New(global)) = save("formal") else {
            panic!("a new scenario")
        };
        assert_eq!(global.compiled.map(|c| c.scenario), Some("formal".into()));
        assert_eq!(
            save(&"a".repeat(MAX_SCENARIO_CHARS + 1)),
            Err(SCENARIO_TOO_LONG)
        );
    }

    #[test]
    fn emptying_the_global_scenario_keeps_guarding_with_the_questions_in_use() {
        let mut settings = settings();
        assert_eq!(save_global(&mut settings, " "), Err(EMPTY_SCENARIO));
        assert!(matches!(
            readiness(&settings, None, None),
            Readiness::Check { .. }
        ));
        assert!(!to_compile(&settings, None, None));
        assert_eq!(save_global(&mut settings, " short "), Ok(()));
        assert_eq!(settings.scenario, "short");
    }
}
