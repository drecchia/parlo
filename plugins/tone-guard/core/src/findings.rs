//! A verdict as what the hook answers.
//!
//! One rule holds whatever the settings: a text that could not be judged
//! never passes in silence. It is held with a finding that says so, or the
//! hook fails and the host says why it was not checked.

use parlo_plugin_types::{Error, Finding, Findings, Label, Severity, code};

use crate::i18n::error_text;
use crate::report::Report;
use crate::{Settings, Verdict};

/// The same whichever questions failed: a ticket's text never changes, so a
/// text the user sends anyway is not blocked again because another question
/// failed the second time.
pub const REJECTED: &str = "rejected";
pub const NOT_CHECKED: &str = "not-checked";

/// What the hook answers once a check ended.
pub fn outcome(settings: &Settings, result: Result<Verdict, String>) -> Result<Findings, Error> {
    match result {
        Ok(Verdict::Approved) => Ok(Findings::default()),
        Ok(Verdict::Rejected(report)) => Ok(rejected(settings, &report)),
        Err(error) => unjudged(settings, &error),
    }
}

fn one(id: &str, level: Severity, text: Label, settings: &Settings) -> Findings {
    Findings {
        findings: vec![Finding {
            id: id.to_owned(),
            level,
            text,
            // Without an answer the text can only be edited or deleted.
            answer: settings.allow_send_anyway.then(|| "Send anyway".into()),
        }],
    }
}

/// One finding however many questions failed, since each costs a click; the
/// questions are in the plugin's part of the card ([`crate::report::lines`]).
fn rejected(settings: &Settings, report: &Report) -> Findings {
    let text = crate::report::lines(report)
        .blocked_by
        .unwrap_or_else(|| "Blocked by the tone guard, not sent".into());
    one(REJECTED, Severity::Stop, text, settings)
}

/// A text the classifier could not judge: held, or, when Settings fails open,
/// an error, so that the host's `on-error` lets it go and says why. An empty
/// list of findings would pass it in silence.
pub fn unjudged(settings: &Settings, error: &str) -> Result<Findings, Error> {
    let reason = error_text(error);
    if !settings.fail_open {
        return Ok(one(NOT_CHECKED, Severity::Unchecked, reason, settings));
    }
    let mut failure = Error::new(code::FAILED, error);
    failure.detail = Some(serde_json::json!({ "reason": reason }));
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decisions::{Check, SAMPLE, parse_compiled};
    use crate::i18n::tests::drawn;
    use crate::{Compiled, DEFAULT_CLASSIFIER, NO_PROVIDER, NOT_COMPILED, TOO_LONG, UNREADABLE};

    fn settings(fail_open: bool, allow_send_anyway: bool) -> Settings {
        Settings {
            enabled: true,
            fail_open,
            allow_send_anyway,
            ..Settings::default()
        }
    }

    fn report(names: &[(&str, bool)]) -> Report {
        Report {
            checks: names
                .iter()
                .map(|(question, passed)| Check {
                    question: (*question).into(),
                    passed: *passed,
                    expected: vec!["true".into()],
                    detected: None,
                    confidence: 0.1,
                    threshold: 0.7,
                })
                .collect(),
        }
    }

    #[test]
    fn a_rejection_is_one_click_and_only_when_settings_offers_it() {
        let failed = report(&[("complies", false), ("tone", false), ("rude", true)]);
        for allow in [false, true] {
            // Failing open changes nothing for a text that was judged.
            for open in [false, true] {
                let verdict = Ok(Verdict::Rejected(failed.clone()));
                let findings = outcome(&settings(open, allow), verdict).unwrap().findings;
                assert_eq!(findings.len(), 1);
                assert_eq!(findings[0].level, Severity::Stop);
                assert_eq!(findings[0].answer.is_some(), allow);
                assert_eq!(drawn(&findings[0].text), "Bloqueada por: complies, tone");
            }
        }
        let passed = outcome(&settings(false, false), Ok(Verdict::Approved));
        assert_eq!(passed, Ok(Findings::default()));
    }

    #[test]
    fn what_cannot_be_judged_is_said_under_every_setting() {
        let compiled = Compiled {
            questions: parse_compiled(SAMPLE).unwrap(),
            scenario: "formal".into(),
            model: DEFAULT_CLASSIFIER.into(),
            source: String::new(),
            at: 1,
        };
        let malformed = crate::classified(&compiled, 0.7, "<html>approved</html>").unwrap_err();
        assert_eq!(malformed, UNREADABLE);
        let nested = format!("{NOT_COMPILED}: {NO_PROVIDER}");
        for error in [&malformed, TOO_LONG, &nested, "words of the network"] {
            let reason = error_text(error);
            for allow in [false, true] {
                let held = outcome(&settings(false, allow), Err(error.to_owned())).unwrap();
                let [finding] = held.findings.as_slice() else {
                    panic!("one finding: {held:?}")
                };
                assert_eq!(finding.level, Severity::Unchecked);
                assert_eq!(finding.text, reason);
                assert_eq!(finding.answer.is_some(), allow);

                let failure = outcome(&settings(true, allow), Err(error.to_owned())).unwrap_err();
                assert_eq!(
                    failure.detail.unwrap()["reason"],
                    serde_json::to_value(&reason).unwrap()
                );
            }
        }
        assert_eq!(
            drawn(&error_text(&nested)),
            "As perguntas da guarda de tom ainda não foram compiladas: Escolha o provedor da \
             guarda de tom nas Configurações"
        );
    }
}
