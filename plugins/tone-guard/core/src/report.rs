//! Why the classifier blocked a text, question by question: which failed,
//! what each expected, what the classifier found most likely, and how likely
//! the expected answers were against the threshold; the questions that
//! passed; and, with more than one question, the rule that every one must
//! pass.
//!
//! A report is kept as JSON ([`Report::encode`]). A reason kept by an
//! earlier build (`complies = true: 12% < 70%, tone = formal/neutral: 26% <
//! 70%`) still reads, with what it says: the failed questions, without
//! what was detected or which passed. Anything else (an error that kept the
//! text from a check) is not a report.

use parlo_plugin_types::Label;
use serde::{Deserialize, Serialize};

use super::decisions::Check;

pub(crate) const BLOCKED_BY: &str = "Blocked by: {questions}";
pub(crate) const PASSED: &str = "Passed: {questions}";
pub(crate) const RULE: &str = "Every question must pass: one that fails blocks the text.";
pub(crate) const EXPECTED: &str = "expected: {answer}";
pub(crate) const ACCEPTED: &str = "accepted (any one): {answers}";
pub(crate) const DETECTED: &str = "detected: {answer} ({percent}%)";
pub(crate) const CONFIDENCE: &str = "confidence {percent}% (minimum {threshold}%)";

/// How failed questions read in a reason's summary, as earlier builds kept
/// them.
pub const FAILURE_SEPARATOR: &str = ", ";

/// Every question of a rejected text, as checked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub checks: Vec<Check>,
}

impl Report {
    /// The report as a held text's reason keeps it.
    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| self.to_string())
    }

    /// A held text's reason read as a report: one of this build, or the
    /// failed questions of an earlier one. `None` for an error.
    pub fn parse(reason: &str) -> Option<Self> {
        let reason = reason.trim();
        if reason.starts_with('{') {
            return serde_json::from_str::<Self>(reason)
                .ok()
                .filter(|report| !report.checks.is_empty());
        }
        let checks = reason
            .split(FAILURE_SEPARATOR)
            .map(legacy_failure)
            .collect::<Option<Vec<_>>>()?;
        (!checks.is_empty()).then_some(Self { checks })
    }

    /// The questions that failed.
    pub fn failed(&self) -> impl Iterator<Item = &Check> {
        self.checks.iter().filter(|check| !check.passed)
    }

    /// The questions that passed (none, for an earlier build's reason).
    pub fn passed(&self) -> impl Iterator<Item = &Check> {
        self.checks.iter().filter(|check| check.passed)
    }
}

impl std::fmt::Display for Report {
    /// The failed questions as earlier builds named them, for the rewriting
    /// model: `complies = true: 12% < 70%, tone = formal/neutral: 26% < 70%`.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let failures: Vec<String> = self
            .failed()
            .map(|check| check.failure().to_string())
            .collect();
        formatter.write_str(&failures.join(FAILURE_SEPARATOR))
    }
}

/// One failed question of an earlier build's reason:
/// `tone = formal/neutral: 26% < 70%`.
fn legacy_failure(part: &str) -> Option<Check> {
    let (head, numbers) = part.split_once(": ")?;
    let (question, answers) = head.split_once(" = ")?;
    let (confidence, threshold) = numbers.split_once(" < ")?;
    let percent = |text: &str| -> Option<f64> {
        let value: f64 = text.trim().strip_suffix('%')?.parse().ok()?;
        (0.0..=100.0).contains(&value).then_some(value / 100.0)
    };
    let question = question.trim();
    if question.is_empty() || question.contains(char::is_whitespace) {
        return None;
    }
    Some(Check {
        question: question.to_owned(),
        passed: false,
        expected: answers.split('/').map(str::to_owned).collect(),
        detected: None,
        confidence: percent(confidence)?,
        threshold: percent(threshold)?,
    })
}

/// A report as the card draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct Lines {
    /// `Blocked by: is_formal, tone_style`, with more than one question.
    pub blocked_by: Option<Label>,
    /// Each failed question and the parts of its line, a ` · ` between them.
    pub failed: Vec<(Label, Vec<Label>)>,
    /// `Passed: complies, has_profanity`, with more than one question and
    /// one that passed.
    pub passed: Option<Label>,
    /// That every question must pass, with more than one question.
    pub rule: Option<Label>,
}

/// A percentage as the card shows it. A confidence is rounded down, so that
/// a failure never reads as reaching its threshold (69.6% shows 69%).
fn percent(value: f64, down: bool) -> String {
    let value = value * 100.0;
    let shown = if down {
        (value + 1e-6).floor()
    } else {
        value.round()
    };
    format!("{shown}")
}

/// One failed question's line: `expected: true · detected: false (66%) ·
/// confidence 34% (minimum 63%)`, or with several accepted answers
/// `accepted (any one): formal, neutral · detected: aggressive (51%) · …`.
pub fn detail(check: &Check) -> Vec<Label> {
    let mut parts = Vec::with_capacity(3);
    parts.push(match check.expected.as_slice() {
        [answer] => Label::with(EXPECTED, [("answer", answer.as_str().into())]),
        answers => Label::with(ACCEPTED, [("answers", answers.join(", ").into())]),
    });
    if let Some((answer, probability)) = &check.detected {
        parts.push(Label::with(
            DETECTED,
            [
                ("answer", answer.as_str().into()),
                ("percent", percent(*probability, false).into()),
            ],
        ));
    }
    parts.push(Label::with(
        CONFIDENCE,
        [
            ("percent", percent(check.confidence, true).into()),
            ("threshold", percent(check.threshold, false).into()),
        ],
    ));
    parts
}

/// The report's lines. A scenario of one question reads as that question's
/// line alone.
pub fn lines(report: &Report) -> Lines {
    let several = report.checks.len() > 1;
    let names = |checks: &mut dyn Iterator<Item = &Check>| {
        checks
            .map(|check| check.question.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let passed = names(&mut report.passed());
    Lines {
        blocked_by: several.then(|| {
            Label::with(
                BLOCKED_BY,
                [("questions", names(&mut report.failed()).into())],
            )
        }),
        failed: report
            .failed()
            .map(|check| (Label::verbatim(check.question.as_str()), detail(check)))
            .collect(),
        passed: (several && !passed.is_empty())
            .then(|| Label::with(PASSED, [("questions", passed.into())])),
        rule: several.then(|| RULE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::tests::drawn as portuguese;

    /// The lines as text, each label drawn by `draw`.
    struct Drawn {
        blocked_by: Option<String>,
        failed: Vec<(String, String)>,
        passed: Option<String>,
        rule: Option<String>,
    }

    fn draw(report: &Report, draw: fn(&Label) -> String) -> Drawn {
        let lines = lines(report);
        Drawn {
            blocked_by: lines.blocked_by.as_ref().map(draw),
            failed: lines
                .failed
                .iter()
                .map(|(question, parts)| {
                    let parts: Vec<String> = parts.iter().map(draw).collect();
                    (draw(question), parts.join(" · "))
                })
                .collect(),
            passed: lines.passed.as_ref().map(draw),
            rule: lines.rule.as_ref().map(draw),
        }
    }

    fn source(label: &Label) -> String {
        crate::i18n::tests::draw(label, &Default::default())
    }

    fn drawn(report: &Report) -> Drawn {
        draw(report, source)
    }

    fn check(
        question: &str,
        passed: bool,
        expected: &[&str],
        detected: (&str, f64),
        confidence: f64,
    ) -> Check {
        Check {
            question: question.into(),
            passed,
            expected: expected.iter().map(|answer| (*answer).to_owned()).collect(),
            detected: Some((detected.0.into(), detected.1)),
            confidence,
            threshold: 0.63,
        }
    }

    /// The issue's case: a yes/no question and a choice of two accepted
    /// options both failed, a third passed.
    fn issue() -> Report {
        Report {
            checks: vec![
                check("complies", true, &["true"], ("true", 0.8), 0.8),
                check("is_formal", false, &["true"], ("false", 0.66), 0.34),
                check(
                    "tone_style",
                    false,
                    &["formal_complaining", "formal_friendly"],
                    ("aggressive", 0.51),
                    0.44,
                ),
            ],
        }
    }

    #[test]
    fn a_report_names_what_blocked_and_what_passed_one_question_a_line() {
        let lines = drawn(&issue());
        assert_eq!(
            lines.blocked_by.as_deref(),
            Some("Blocked by: is_formal, tone_style")
        );
        assert_eq!(
            lines.failed,
            [
                (
                    "is_formal".to_owned(),
                    "expected: true · detected: false (66%) · confidence 34% (minimum 63%)".to_owned()
                ),
                (
                    "tone_style".to_owned(),
                    "accepted (any one): formal_complaining, formal_friendly · detected: aggressive (51%) · confidence 44% (minimum 63%)".to_owned()
                ),
            ]
        );
        assert_eq!(lines.passed.as_deref(), Some("Passed: complies"));
        assert!(lines.rule.is_some());
    }

    #[test]
    fn a_scenario_of_one_question_reads_as_its_line_alone() {
        let report = Report {
            checks: vec![check("complies", false, &["true"], ("false", 0.69), 0.31)],
        };
        let lines = drawn(&report);
        assert_eq!(lines.blocked_by, None);
        assert_eq!(lines.passed, None);
        assert_eq!(lines.rule, None);
        assert_eq!(lines.failed.len(), 1);
    }

    #[test]
    fn a_confidence_never_reads_as_reaching_its_threshold() {
        let mut report = issue();
        report.checks[1].confidence = 0.6299;
        let lines = drawn(&report);
        assert!(
            lines.failed[0].1.contains("confidence 62% (minimum 63%)"),
            "{:?}",
            lines.failed
        );
    }

    #[test]
    fn the_report_is_kept_and_read_back_with_its_summary() {
        let report = issue();
        let kept = report.encode();
        assert_eq!(Report::parse(&kept), Some(report.clone()));
        assert_eq!(
            report.to_string(),
            "is_formal = true: 34% < 63%, tone_style = formal_complaining/formal_friendly: 44% < 63%"
        );
    }

    #[test]
    fn an_earlier_reason_reads_as_its_failed_questions() {
        let report =
            Report::parse("is_formal = true: 34% < 63%, tone_style = formal_complaining/formal_friendly: 44% < 63%")
                .unwrap();
        assert_eq!(report.checks.len(), 2);
        assert!(
            report
                .checks
                .iter()
                .all(|check| !check.passed && check.detected.is_none())
        );
        assert_eq!(
            report.checks[1].expected,
            ["formal_complaining", "formal_friendly"]
        );
        let lines = drawn(&report);
        assert_eq!(
            lines.blocked_by.as_deref(),
            Some("Blocked by: is_formal, tone_style")
        );
        assert_eq!(
            lines.failed[0].1,
            "expected: true · confidence 34% (minimum 63%)"
        );
        assert_eq!(lines.passed, None);
        // Errors are not reports.
        for error in [
            "Not checked: The classifier's answer was not understood",
            "Unblock this contact to send messages.",
            "Rude",
            "{not json",
            "",
        ] {
            assert_eq!(Report::parse(error), None, "{error}");
        }
    }

    #[test]
    fn the_lines_are_translated() {
        let lines = draw(&issue(), portuguese);
        assert_eq!(
            lines.blocked_by.as_deref(),
            Some("Bloqueada por: is_formal, tone_style")
        );
        assert_eq!(
            lines.failed[0].1,
            "esperado: true · detectado: false (66%) · confiança 34% (mínimo 63%)"
        );
        assert!(
            lines.failed[1]
                .1
                .starts_with("aceitas (qualquer uma): formal_complaining, formal_friendly")
        );
    }
}
