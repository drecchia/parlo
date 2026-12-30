//! The errors as labels, translated from `i18n/` when the host draws them.

use std::collections::BTreeMap;

use parlo_plugin_types::{Arg, Error, Label, code};

/// The host's own words for a provider that cannot be used, as in Settings >
/// Providers.
pub const UNKNOWN: &str = "This provider was removed. Choose another in Settings.";
pub const NO_KEY: &str = "No API key is saved for this provider. Add it in Settings > Providers.";
pub const KEY_ELSEWHERE: &str = "The provider's endpoint changed after its API key was saved. Enter the key again in Settings > Providers.";
pub const LOCKED: &str = "Could not read the OS keyring. Unlock it and try again.";

/// The errors with no part of their own.
pub(crate) const ERRORS: [&str; 15] = [
    crate::NO_PROVIDER,
    crate::TOO_LONG,
    crate::SCENARIO_TOO_LONG,
    crate::STOPPED,
    crate::UNREADABLE,
    crate::UNANSWERED,
    crate::NOT_COMPILED,
    crate::EMPTY,
    crate::EMPTY_SCENARIO,
    crate::LIMITED,
    crate::CHAT_NOT_COMPILED,
    UNKNOWN,
    NO_KEY,
    KEY_ELSEWHERE,
    LOCKED,
];

/// The errors with a part of their own, in braces.
pub(crate) const TEMPLATES: [&str; 4] = [
    crate::decisions::INVALID,
    crate::REFUSED,
    crate::HTTP,
    crate::UNREACHABLE,
];

/// An error of a host call, as this crate words it: a contract code the user
/// can act on, else the host's message.
pub fn host_error(error: &Error) -> String {
    match error.code.as_str() {
        code::PROVIDER_UNKNOWN => UNKNOWN,
        code::NO_KEY => NO_KEY,
        code::KEY_OTHER_ORIGIN => KEY_ELSEWHERE,
        code::KEYRING_UNAVAILABLE => LOCKED,
        _ if error.message.is_empty() => crate::STOPPED,
        _ => &error.message,
    }
    .to_owned()
}

/// The parts of `text` in `template`'s braces, if `text` is `template`
/// filled in.
fn fill(template: &str, text: &str) -> Option<BTreeMap<String, Arg>> {
    let (first, mut pattern) = template.split_once('{').unwrap_or((template, ""));
    let mut rest = text.strip_prefix(first)?;
    let mut values = BTreeMap::new();
    while let Some((name, after)) = pattern.split_once('}') {
        let (literal, next) = after.split_once('{').unwrap_or((after, ""));
        let (value, tail) = if literal.is_empty() {
            (rest, "")
        } else {
            rest.split_once(literal)?
        };
        values.insert(name.to_owned(), value.into());
        rest = tail;
        pattern = next;
    }
    rest.is_empty().then_some(values)
}

/// An error as a label. A known one is translated, a chain of them
/// ("context: cause") part by part; anything else (a model's name, the
/// network's own words) is as it is.
pub fn error_text(error: &str) -> Label {
    if ERRORS.contains(&error) {
        return error.into();
    }
    for template in TEMPLATES {
        if let Some(args) = fill(template, error) {
            return Label::Key {
                key: template.to_owned(),
                args,
            };
        }
    }
    match error.split_once(": ") {
        Some((context, cause)) => Label::with(
            "{context}: {cause}",
            [
                ("context", error_text(context).into()),
                ("cause", error_text(cause).into()),
            ],
        ),
        None => Label::verbatim(error),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn catalog() -> BTreeMap<String, String> {
        serde_json::from_str(include_str!("../../i18n/pt-BR.json")).unwrap()
    }

    /// A label as the host draws it with `catalog`.
    pub(crate) fn draw(label: &Label, catalog: &BTreeMap<String, String>) -> String {
        let find = |key: &String| catalog.get(key).unwrap_or(key).clone();
        match label {
            Label::Text(text) => find(text),
            Label::Verbatim { verbatim } => verbatim.clone(),
            Label::Key { key, args } => args.iter().fold(find(key), |text, (name, value)| {
                let value = match value {
                    Arg::Text(text) => text.clone(),
                    Arg::Label(label) => draw(label, catalog),
                    Arg::Moment { at, .. } => at.to_string(),
                };
                text.replace(&format!("{{{name}}}"), &value)
            }),
        }
    }

    /// The same, in Portuguese.
    pub(crate) fn drawn(label: &Label) -> String {
        draw(label, &catalog())
    }

    fn read(error: &str) -> String {
        drawn(&error_text(error))
    }

    fn placeholders(text: &str) -> Vec<&str> {
        let mut names: Vec<&str> = text
            .split('{')
            .skip(1)
            .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
            .collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn everything_this_crate_says_is_translated() {
        let catalog = catalog();
        let said = [
            "Send anyway",
            "Blocked by the tone guard, not sent",
            crate::report::BLOCKED_BY,
            crate::report::PASSED,
            crate::report::RULE,
            crate::report::EXPECTED,
            crate::report::ACCEPTED,
            crate::report::DETECTED,
            crate::report::CONFIDENCE,
        ];
        for source in said.iter().chain(&ERRORS).chain(&TEMPLATES) {
            assert!(catalog.contains_key(*source), "{source:?}");
        }
        for (source, translation) in &catalog {
            assert_eq!(placeholders(source), placeholders(translation), "{source}");
        }
    }

    #[test]
    fn errors_are_translated_with_their_parts() {
        assert_eq!(
            read(crate::NO_PROVIDER),
            "Escolha o provedor da guarda de tom nas Configurações"
        );
        assert_eq!(
            read("The provider answered HTTP 500 for some/model"),
            "O provedor respondeu HTTP 500 para some/model"
        );
        assert_eq!(
            read("The provider refused the API key (HTTP 401)"),
            "O provedor recusou a chave de API (HTTP 401)"
        );
        assert_eq!(
            read(
                "The compiled questions are not valid: question \"tone\": pass names no option \"x\""
            ),
            "As perguntas compiladas não são válidas: question \"tone\": pass names no option \"x\""
        );
        assert_eq!(
            read(
                "The provider at openrouter.ai could not be reached: \
                 error sending request: invalid peer certificate: UnknownIssuer"
            ),
            "Não foi possível acessar o provedor em openrouter.ai: \
             error sending request: invalid peer certificate: UnknownIssuer"
        );
        assert_eq!(
            read(&format!("{}: {NO_KEY}", crate::NOT_COMPILED)),
            "As perguntas da guarda de tom ainda não foram compiladas: Nenhuma chave de API \
             salva para este provedor. Adicione-a em Configurações > Provedores."
        );
        assert_eq!(read("anything else"), "anything else");
    }

    #[test]
    fn words_that_are_not_ours_are_not_translated() {
        assert_eq!(drawn(&"Rewrite".into()), "Reescrever");
        assert_eq!(drawn(&Label::verbatim("Rewrite")), "Rewrite");
        assert_eq!(read("Rewrite"), "Rewrite");
    }

    #[test]
    fn a_host_error_reads_as_what_to_do_about_it() {
        let error = Error::new(code::NO_KEY, "no key");
        assert_eq!(host_error(&error), NO_KEY);
        assert_eq!(host_error(&Error::new(code::OFFLINE, "offline")), "offline");
        assert_eq!(host_error(&Error::new(code::FAILED, "")), crate::STOPPED);
    }
}
