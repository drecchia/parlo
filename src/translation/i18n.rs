//! This feature's interface strings.
//!
//! They live in catalogs of their own, `assets/translation/i18n/`, in the
//! app's format (gettext PO), compiled at build time by the same
//! fastframe-i18n compiler as the app's (`build.rs`). They are kept apart
//! from `assets/i18n/` because upstream regenerates those catalogs on every
//! release: a fork's entries there would conflict on every sync. Only
//! Brazilian Portuguese is translated so far; any other language, and a
//! string missing here, falls back to the app's catalog, then to English.

use std::borrow::Cow;

use crate::i18n::Locale;

include!(concat!(env!("OUT_DIR"), "/translation/catalogs.rs"));

/// The app's language, read against this feature's catalogs.
#[derive(Clone, Copy)]
struct Catalog(Locale);

impl fastframe_i18n::Locale for Catalog {
    fn catalog(self) -> Option<&'static dyn fastframe_i18n::Translator> {
        match self.0 {
            Locale::PortugueseBrazil => Some(&pt_br::Translator),
            _ => None,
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
const ERRORS: [&str; 18] = [
    super::RATE_LIMITED,
    super::TOO_LONG,
    super::STOPPED,
    super::NO_KEY,
    "The translation came back empty",
    "The provider's answer could not be read",
    "The provider's answer was not understood",
    "The provider's answer had no text",
    "The translation endpoint must start with https://",
    "The translation endpoint must not hold credentials, a query or a fragment",
    "HTTP is allowed only for an endpoint on this computer",
    "Could not remove the translation API key",
    "Could not save the translation API key in the OS keyring",
    "Could not verify the saved translation API key",
    "The OS keyring did not keep the translation API key",
    "The translation API key in the OS keyring is not text",
    "Unlock your OS keyring and try again",
    "The OS keyring could not open the translation API key",
];

/// The errors with a part of their own, in braces.
const TEMPLATES: [&str; 3] = [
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
        None => error.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/translation/i18n");

    /// The `msgid`s of a catalog with a non-empty `msgstr`, or of the
    /// template.
    fn entries(text: &str, template: bool) -> Vec<String> {
        let unquote = |line: &str, key: &str| {
            line.strip_prefix(key)
                .map(|rest| rest.trim().trim_matches('"').to_owned())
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
    fn every_catalog_translates_every_string() {
        let template = std::fs::read_to_string(format!("{FOLDER}/translation.pot")).unwrap();
        let strings = entries(&template, true);
        assert!(strings.len() > 40, "{} strings", strings.len());
        for entry in std::fs::read_dir(FOLDER).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "po") {
                continue;
            }
            let translated = entries(&std::fs::read_to_string(&path).unwrap(), false);
            for source in &strings {
                assert!(
                    translated.contains(source),
                    "{} lacks {source:?}",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn errors_read_in_the_readers_language() {
        let pt = Locale::PortugueseBrazil;
        for &error in ERRORS.iter().chain(&TEMPLATES) {
            assert_ne!(gettext(pt, error), error, "{error:?}");
        }
        assert_eq!(
            error_text(pt, "The provider answered HTTP 500 for m/x: y"),
            "O provedor respondeu HTTP 500 para m/x: y"
        );
        assert_eq!(
            error_text(pt, "The provider refused the API key (HTTP 401)"),
            "O provedor recusou a chave de API (HTTP 401)"
        );
        // A chain, and a model's name before the error.
        assert_eq!(
            error_text(
                pt,
                "Unlock your OS keyring and try again: Platform secure storage failure"
            ),
            "Desbloqueie o chaveiro do sistema e tente de novo: Platform secure storage failure"
        );
        assert_eq!(
            error_text(pt, "google/gemma: The provider's answer had no text"),
            "google/gemma: A resposta do provedor veio sem texto"
        );
        assert_eq!(
            error_text(
                pt,
                "The provider at openrouter.ai could not be reached: \
                 error sending request: invalid peer certificate: UnknownIssuer"
            ),
            "Não foi possível falar com o provedor em openrouter.ai: \
             error sending request: invalid peer certificate: UnknownIssuer"
        );
        assert_eq!(error_text(pt, "something else"), "something else");
        assert_eq!(
            error_text(Locale::English, super::super::NO_KEY),
            super::super::NO_KEY
        );
    }

    #[test]
    fn the_catalogs_are_read_through_the_apps_gettext() {
        assert_eq!(gettext(Locale::English, "Translate"), "Translate");
        assert_eq!(gettext(Locale::PortugueseBrazil, "Translate"), "Traduzir");
        assert_eq!(
            gettext(Locale::PortugueseBrazil, "Translating to {language}…"),
            "Traduzindo para {language}…"
        );
        // Not translated here: the app's own catalog, else English.
        assert_eq!(
            gettext(Locale::German, "Translation failed, nothing was sent"),
            "Translation failed, nothing was sent"
        );
    }
}
