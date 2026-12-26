//! This feature's interface strings.
//!
//! They live in catalogs of their own, `assets/translation/i18n/`, in the
//! app's format (gettext PO), compiled at build time by the same
//! fastframe-i18n compiler as the app's (`build.rs`). They are kept apart
//! from `assets/i18n/` because upstream regenerates those catalogs on every
//! release: a fork's entries there would conflict on every sync. Brazilian
//! Portuguese is translated in full; every other language the app offers has
//! the provider choice ([`PROVIDER_STRINGS`]) so far. A string missing here
//! falls back to the app's catalog, then to English.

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

/// The strings of the provider choice, which every catalog translates.
pub const PROVIDER_STRINGS: [&str; 7] = [
    "Provider",
    super::PROVIDER_HELP,
    super::NO_PROVIDERS,
    "Choose a provider",
    "Open Providers",
    super::NO_PROVIDER,
    super::MIGRATED,
];

/// Translates `source` from this feature's catalog, else the app's.
pub fn gettext(locale: Locale, source: &'static str) -> Cow<'static, str> {
    let own = fastframe_i18n::gettext(Catalog(locale), source);
    if own.as_ref() != source {
        return crate::brand::rebrand(own);
    }
    crate::i18n::gettext(locale, source)
}

/// The errors the worker and the provider report, word for word. The
/// chosen provider's own (removed, no key, key for another endpoint, a
/// locked keyring) come from Settings > Providers' catalogs.
const ERRORS: [&str; 8] = [
    super::RATE_LIMITED,
    super::TOO_LONG,
    super::STOPPED,
    super::NO_PROVIDER,
    "The translation came back empty",
    "The provider's answer could not be read",
    "The provider's answer was not understood",
    "The provider's answer had no text",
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
    let provider = crate::llm_providers::i18n::error_text(locale, error);
    if provider != error {
        return provider;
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
    fn every_catalog_translates_every_string_it_must() {
        let template = std::fs::read_to_string(format!("{FOLDER}/translation.pot")).unwrap();
        let strings = entries(&template, true);
        assert!(strings.len() > 40, "{} strings", strings.len());
        for source in PROVIDER_STRINGS {
            assert!(strings.iter().any(|known| known == source), "{source:?}");
        }
        let mut catalogs = 0;
        for entry in std::fs::read_dir(FOLDER).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "po") {
                continue;
            }
            catalogs += 1;
            let translated = entries(&std::fs::read_to_string(&path).unwrap(), false);
            // Brazilian Portuguese translates everything; the others the
            // provider choice so far.
            let required: Vec<&str> = if path.ends_with("pt-BR.po") {
                strings.iter().map(String::as_str).collect()
            } else {
                PROVIDER_STRINGS.to_vec()
            };
            for source in required {
                assert!(
                    translated.iter().any(|known| known == source),
                    "{} lacks {source:?}",
                    path.display()
                );
            }
        }
        // Every language the app offers but English, the source. At least: this
        // branch may sit on an older upstream, which offers fewer.
        assert!(catalogs >= Locale::ALL.len() - 1);
    }

    #[test]
    fn the_provider_choice_reads_in_every_language() {
        for locale in crate::i18n::Locale::ALL {
            if fastframe_i18n::Locale::catalog(Catalog(locale)).is_none() {
                continue;
            }
            for source in PROVIDER_STRINGS {
                assert_ne!(gettext(locale, source), source, "{source:?}");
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
        // The chosen provider's errors, from Settings > Providers' catalogs.
        for error in [
            crate::llm_providers::UNKNOWN,
            crate::llm_providers::NO_KEY,
            crate::llm_providers::KEY_ELSEWHERE,
            crate::llm_providers::keys::LOCKED,
        ] {
            assert_eq!(
                error_text(pt, error),
                crate::llm_providers::i18n::error_text(pt, error)
            );
            assert_ne!(error_text(pt, error), error, "{error:?}");
        }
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
            error_text(Locale::English, super::super::NO_PROVIDER),
            super::super::NO_PROVIDER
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
