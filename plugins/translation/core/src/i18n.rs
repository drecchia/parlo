//! The errors as labels the host translates from `i18n/`. Ported from
//! `src/translation/i18n.rs`.

use parlo_plugin_types::{Arg, Label};

use super::provider::{KEY_ELSEWHERE, LOCKED, NO_KEY, UNKNOWN};

/// The errors that are reported word for word.
const ERRORS: [&str; 12] = [
    super::RATE_LIMITED,
    super::TOO_LONG,
    super::STOPPED,
    super::NO_PROVIDER,
    "The translation came back empty",
    "The provider's answer could not be read",
    "The provider's answer was not understood",
    "The provider's answer had no text",
    UNKNOWN,
    NO_KEY,
    KEY_ELSEWHERE,
    LOCKED,
];

/// The errors with a part of their own, in braces.
const TEMPLATES: [&str; 3] = [
    "The provider refused the API key (HTTP {code})",
    "The provider answered HTTP {code} for {model}",
    "The provider at {host} could not be reached: {error}",
];

/// A label whose text has parts of its own.
pub(crate) fn label<const N: usize>(key: &str, args: [(&str, Arg); N]) -> Label {
    Label::Key {
        key: key.to_owned(),
        args: args
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    }
}

/// The parts of `text` in `template`'s braces, if `text` is `template`
/// filled in.
fn fill<'a>(template: &'static str, text: &'a str) -> Option<Vec<(&'static str, &'a str)>> {
    let (first, mut pattern) = template.split_once('{').unwrap_or((template, ""));
    let mut rest = text.strip_prefix(first)?;
    let mut values = Vec::new();
    while let Some((name, after)) = pattern.split_once('}') {
        let (literal, next) = after.split_once('{').unwrap_or((after, ""));
        let (value, tail) = if literal.is_empty() {
            (rest, "")
        } else {
            rest.split_once(literal)?
        };
        values.push((name, value));
        rest = tail;
        pattern = next;
    }
    rest.is_empty().then_some(values)
}

/// An error of this feature for the reader: a known one to be translated, a
/// chain of them ("context: cause") part by part, anything else (a model's
/// name, the network's own words) as it is.
pub fn error_label(error: &str) -> Label {
    if ERRORS.contains(&error) {
        return error.into();
    }
    for template in TEMPLATES {
        if let Some(values) = fill(template, error) {
            return Label::Key {
                key: template.to_owned(),
                args: values
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value.into()))
                    .collect(),
            };
        }
    }
    match error.split_once(": ") {
        Some((head, tail)) => label(
            "{head}: {tail}",
            [
                ("head", error_label(head).into()),
                ("tail", error_label(tail).into()),
            ],
        ),
        None => Label::verbatim(error),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// What the host shows for a label in Brazilian Portuguese; a source
    /// string without a translation panics, unless it has no words.
    pub(crate) fn shown(label: &Label) -> String {
        let catalog: BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../i18n/pt-BR.json")).expect("a flat catalog");
        let (key, args) = match label {
            Label::Verbatim { verbatim } => return verbatim.clone(),
            Label::Text(text) => (text, &BTreeMap::new()),
            Label::Key { key, args } => (key, args),
        };
        let mut text = match catalog.get(key) {
            Some(text) => text.clone(),
            None if key == "{head}: {tail}" => key.clone(),
            None => panic!("not translated: {key:?}"),
        };
        for (name, value) in args {
            let part = format!("{{{name}}}");
            assert!(text.contains(&part), "{key:?} lost {part}");
            let value = match value {
                Arg::Text(value) => value.clone(),
                Arg::Label(value) => shown(value),
                Arg::Moment { .. } => panic!("no moments here"),
            };
            text = text.replace(&part, &value);
        }
        text
    }

    #[test]
    fn every_error_reads_in_portuguese() {
        for error in ERRORS {
            assert_ne!(shown(&error_label(error)), error);
        }
        for (error, expected) in [
            (
                "The provider answered HTTP 500 for m/x: y",
                "O provedor respondeu HTTP 500 para m/x: y",
            ),
            (
                "The provider refused the API key (HTTP 401)",
                "O provedor recusou a chave de API (HTTP 401)",
            ),
            (
                "The provider at openrouter.ai could not be reached: \
                 error sending request: invalid peer certificate: UnknownIssuer",
                "Não foi possível falar com o provedor em openrouter.ai: \
                 error sending request: invalid peer certificate: UnknownIssuer",
            ),
            // The model's name, then the cause.
            (
                "google/gemma: The provider's answer had no text",
                "google/gemma: A resposta do provedor veio sem texto",
            ),
            // The network's own words.
            ("something else", "something else"),
            ("", ""),
        ] {
            assert_eq!(shown(&error_label(error)), expected);
        }
    }
}
