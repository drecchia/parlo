//! The providers' interface strings.
//!
//! They live in catalogs of their own, `assets/llm-providers/i18n/`, in the
//! app's format (gettext PO, one file per language the app offers), compiled
//! at build time by the same fastframe-i18n compiler as the app's
//! (`build.rs`). They are kept apart from `assets/i18n/` because upstream
//! regenerates those catalogs on every release: the fork's entries there
//! would conflict on every sync. A string missing here falls back to the
//! app's catalog, then to English, and every result is rebranded like any
//! other text.

use std::borrow::Cow;

use crate::i18n::Locale;

include!(concat!(env!("OUT_DIR"), "/llm_providers/catalogs.rs"));

/// The app's language, read against these catalogs.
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

/// Translates `source` from these catalogs, else the app's.
pub fn gettext(locale: Locale, source: &'static str) -> Cow<'static, str> {
    let own = fastframe_i18n::gettext(Catalog(locale), source);
    if own.as_ref() != source {
        return crate::brand::rebrand(own);
    }
    crate::i18n::gettext(locale, source)
}

/// The messages of [`super`] and [`super::keys`], word for word.
const MESSAGES: [&str; 18] = [
    super::UNKNOWN,
    super::NO_KEY,
    super::KEY_ELSEWHERE,
    super::NAME_EMPTY,
    super::NAME_TAKEN,
    super::ENDPOINT_EMPTY,
    super::ENDPOINT_SCHEME,
    super::ENDPOINT_PARTS,
    super::ENDPOINT_HTTP,
    super::KEY_REQUIRED,
    super::KEY_AGAIN,
    super::keys::SAVE_FAILED,
    super::keys::VERIFY_FAILED,
    super::keys::REMOVE_FAILED,
    super::keys::NOT_TEXT,
    super::keys::LOCKED,
    "Local or OpenAI-compatible",
    "Providers",
];

/// One of this module's messages in the reader's language; anything else
/// as it is.
pub fn error_text(locale: Locale, error: &str) -> String {
    match MESSAGES.iter().find(|known| **known == error) {
        Some(known) => gettext(locale, known).into_owned(),
        None => error.to_owned(),
    }
}

/// A kind's name in the reader's language: product names stay as they are.
pub fn kind_label(locale: Locale, kind: super::Kind) -> Cow<'static, str> {
    match kind {
        super::Kind::Local => gettext(locale, kind.label()),
        _ => kind.label().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/llm-providers/i18n");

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

    fn template() -> Vec<String> {
        let text = std::fs::read_to_string(format!("{FOLDER}/llm-providers.pot")).unwrap();
        entries(&text, true)
    }

    #[test]
    fn every_language_translates_every_string() {
        let strings = template();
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
    fn every_message_is_in_the_template() {
        let strings = template();
        for message in MESSAGES {
            assert!(strings.iter().any(|known| known == message), "{message:?}");
        }
    }

    #[test]
    fn every_string_the_settings_ask_for_is_in_the_template() {
        let strings = template();
        let source = include_str!("../ui/settings/llm_providers.rs");
        // Every literal passed to `gettext(locale, "…")` or `tr("…")`.
        for call in ["gettext(locale, \"", "translated(locale, \"", "tr(\""] {
            for (at, _) in source.match_indices(call) {
                let rest = &source[at + call.len()..];
                let end = rest.find('"').unwrap();
                let text = &rest[..end];
                assert!(
                    strings.iter().any(|known| known == text),
                    "{text:?} is not in the template"
                );
            }
        }
    }

    #[test]
    fn the_catalogs_are_read_through_the_apps_gettext() {
        assert_eq!(gettext(Locale::English, "Providers"), "Providers");
        assert_eq!(gettext(Locale::PortugueseBrazil, "Providers"), "Provedores");
        assert_eq!(
            gettext(Locale::PortugueseBrazil, "Cancel"),
            crate::i18n::gettext(Locale::PortugueseBrazil, "Cancel")
        );
        assert_eq!(
            error_text(Locale::PortugueseBrazil, super::super::NAME_EMPTY),
            "Informe um nome."
        );
        assert_eq!(error_text(Locale::German, "anything else"), "anything else");
        assert_eq!(
            kind_label(Locale::German, super::super::Kind::OpenAi),
            "OpenAI"
        );
    }
}
