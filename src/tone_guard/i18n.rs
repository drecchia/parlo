//! This feature's interface strings.
//!
//! They live in catalogs of their own, `assets/tone-guard/i18n/`, in the
//! app's format (gettext PO, one file per language the app offers), compiled
//! at build time by the same fastframe-i18n compiler as the app's
//! (`build.rs`). They are kept apart from `assets/i18n/` because upstream
//! regenerates those catalogs on every release: a fork's entries there would
//! conflict on every sync. A string missing here falls back to the app's
//! catalog, then to English, and every result is rebranded like any other
//! text.

use std::borrow::Cow;

use crate::i18n::Locale;

include!(concat!(env!("OUT_DIR"), "/tone_guard/catalogs.rs"));

/// The app's language, read against this feature's catalogs.
#[derive(Clone, Copy)]
struct Catalog(Locale);

impl fastframe_i18n::Locale for Catalog {
    fn catalog(self) -> Option<&'static dyn fastframe_i18n::Translator> {
        match self.0 {
            Locale::PortugueseBrazil => Some(&pt_br::Translator),
            Locale::PortuguesePortugal => Some(&pt_pt::Translator),
            Locale::German => Some(&de::Translator),
            Locale::Spanish => Some(&es::Translator),
            Locale::French => Some(&fr::Translator),
            Locale::Italian => Some(&it::Translator),
            Locale::Russian => Some(&ru::Translator),
            Locale::ChineseSimplified => Some(&zh_hans::Translator),
            Locale::ChineseTraditional => Some(&zh_hant::Translator),
            Locale::Turkish => Some(&tr::Translator),
            Locale::Indonesian => Some(&id::Translator),
            Locale::Javanese => Some(&jv::Translator),
            Locale::Sundanese => Some(&su::Translator),
            Locale::Dutch => Some(&nl::Translator),
            Locale::Polish => Some(&pl::Translator),
            // By name: an older upstream has no such variant, and English or
            // a language upstream adds later reads in English until its
            // catalog is here.
            other => match other.label() {
                "Українська" => Some(&uk::Translator),
                "Čeština" => Some(&cs::Translator),
                "العربية" => Some(&ar::Translator),
                "עברית" => Some(&he::Translator),
                _ => None,
            },
        }
    }
}

/// Translates `source` from this feature's catalog, else the app's.
pub fn gettext(locale: Locale, source: &'static str) -> Cow<'static, str> {
    let own = fastframe_i18n::gettext(Catalog(locale), source);
    if own.as_ref() != source {
        return crate::brand::rebrand(own);
    }
    crate::i18n::gettext(locale, source)
}

/// The errors the worker and the provider report, word for word.
const ERRORS: [&str; 15] = [
    super::NO_PROVIDER,
    super::TOO_LONG,
    super::STOPPED,
    super::UNREADABLE,
    super::UNANSWERED,
    super::NOT_COMPILED,
    super::EMPTY,
    super::EMPTY_SCENARIO,
    super::INTERRUPTED,
    super::CHAT_NOT_COMPILED,
    super::legacy::MOVE_FAILED,
    "The provider's answer could not be read",
    "The provider's answer was not understood",
    "The provider's answer had no text",
    "Unblock this contact to send messages.",
];

/// The errors with a part of their own, in braces.
const TEMPLATES: [&str; 4] = [
    super::decisions::INVALID,
    "The provider refused the API key (HTTP {code})",
    "The provider answered HTTP {code} for {model}",
    "The provider at {host} could not be reached: {error}",
];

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

/// An error of this feature in the reader's language: a known one
/// translated, a chain of them ("context: cause") part by part, anything
/// else (a model's name, the network's own words) as it is.
pub fn error_text(locale: Locale, error: &str) -> String {
    if let Some(known) = ERRORS.iter().find(|known| **known == error) {
        return gettext(locale, known).into_owned();
    }
    for template in TEMPLATES {
        if let Some(values) = fill(template, error) {
            let mut text = gettext(locale, template).into_owned();
            for (name, value) in values {
                text = text.replace(&format!("{{{name}}}"), value);
            }
            return text;
        }
    }
    match error.split_once(": ") {
        Some((head, tail)) => format!("{}: {}", error_text(locale, head), error_text(locale, tail)),
        // The providers' own errors (Settings > Providers, the keyring),
        // in their catalogs.
        None => crate::llm_providers::i18n::error_text(locale, error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/tone-guard/i18n");

    /// The `msgid`s of a catalog with a non-empty `msgstr`, or of the
    /// template.
    fn entries(text: &str, template: bool) -> Vec<String> {
        let unquote = |line: &str, key: &str| {
            line.strip_prefix(key)
                .map(|rest| rest.trim().trim_matches('"').replace("\\\"", "\""))
        };
        let mut found = Vec::new();
        let mut id = None;
        for line in text.lines() {
            if let Some(value) = unquote(line, "msgid ") {
                id = Some(value);
            } else if let Some(value) = unquote(line, "msgstr ")
                && let Some(source) = id.take()
                && !source.is_empty()
                && (template || !value.is_empty())
            {
                found.push(source);
            }
        }
        found
    }

    #[test]
    fn every_language_translates_every_string() {
        let template = std::fs::read_to_string(format!("{FOLDER}/tone-guard.pot")).unwrap();
        let strings = entries(&template, true);
        assert!(strings.len() > 30, "{} strings", strings.len());
        let mut languages = 0;
        for entry in std::fs::read_dir(FOLDER).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "po") {
                continue;
            }
            languages += 1;
            let translated = entries(&std::fs::read_to_string(&path).unwrap(), false);
            for source in &strings {
                assert!(
                    translated.contains(source),
                    "{} lacks {source:?}",
                    path.display()
                );
            }
        }
        // Every language the app offers but English, the source. At least: this
        // branch may sit on an older upstream, which offers fewer.
        assert!(languages >= Locale::ALL.len() - 1);
    }

    #[test]
    fn every_error_is_in_the_template() {
        let template = std::fs::read_to_string(format!("{FOLDER}/tone-guard.pot")).unwrap();
        let strings = entries(&template, true);
        for error in ERRORS.iter().chain(TEMPLATES.iter()) {
            // The app's own catalog has this one.
            if *error == "Unblock this contact to send messages." {
                continue;
            }
            assert!(strings.iter().any(|known| known == error), "{error:?}");
        }
    }

    #[test]
    fn errors_are_translated_with_their_parts() {
        assert_eq!(
            error_text(Locale::PortugueseBrazil, super::super::NO_PROVIDER),
            "Escolha o provedor da guarda de tom nas Configurações"
        );
        // A provider's own error, from its catalog.
        assert_eq!(
            error_text(Locale::PortugueseBrazil, crate::llm_providers::NO_KEY),
            crate::llm_providers::i18n::gettext(
                Locale::PortugueseBrazil,
                crate::llm_providers::NO_KEY
            )
        );
        assert_ne!(
            error_text(Locale::PortugueseBrazil, crate::llm_providers::NO_KEY),
            crate::llm_providers::NO_KEY
        );
        assert_eq!(
            error_text(
                Locale::PortugueseBrazil,
                "The provider answered HTTP 500 for some/model"
            ),
            "O provedor respondeu HTTP 500 para some/model"
        );
        assert_eq!(
            error_text(
                Locale::PortugueseBrazil,
                "The compiled questions are not valid: question \"tone\": pass names no option \"x\""
            ),
            "As perguntas compiladas não são válidas: question \"tone\": pass names no option \"x\""
        );
        assert_eq!(
            error_text(
                Locale::PortugueseBrazil,
                "The provider at openrouter.ai could not be reached: \
                 error sending request: invalid peer certificate: UnknownIssuer"
            ),
            "Não foi possível acessar o provedor em openrouter.ai: \
             error sending request: invalid peer certificate: UnknownIssuer"
        );
        assert_eq!(error_text(Locale::German, "anything else"), "anything else");
    }

    #[test]
    fn the_catalogs_are_read_through_the_apps_gettext() {
        assert_eq!(gettext(Locale::English, "Tone guard"), "Tone guard");
        assert_eq!(
            gettext(Locale::PortugueseBrazil, "Tone guard"),
            "Guarda de tom"
        );
        assert_eq!(
            gettext(Locale::PortugueseBrazil, "Cancel"),
            crate::i18n::gettext(Locale::PortugueseBrazil, "Cancel")
        );
    }
}
