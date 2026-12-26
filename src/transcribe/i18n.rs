//! Parlo (fork): remote transcription's interface strings (#125).
//!
//! They live in catalogs of their own, `assets/remote-transcription/i18n/`,
//! in the app's format (gettext PO, one file per language the app offers),
//! compiled at build time by `build.rs` apart from upstream's `assets/i18n/`,
//! which upstream regenerates on every release. A string missing here falls
//! back to Settings > Providers' catalogs, then the app's, then English.

use std::borrow::Cow;

use crate::i18n::Locale;

include!(concat!(
    env!("OUT_DIR"),
    "/remote_transcription/catalogs.rs"
));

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

/// Translates `source` from these catalogs, else the providers' and the
/// app's.
pub fn gettext(locale: Locale, source: &'static str) -> Cow<'static, str> {
    let own = fastframe_i18n::gettext(Catalog(locale), source);
    if own.as_ref() != source {
        return crate::brand::rebrand(own);
    }
    crate::llm_providers::i18n::gettext(locale, source)
}

/// This feature's messages, word for word.
const MESSAGES: [&str; 3] = [
    super::NOT_CONFIGURED,
    super::MODEL_EMPTY,
    super::migration::LEGACY_KEY_FAILED,
];

/// A transcription failure in the reader's language: one of this feature's
/// messages or of Settings > Providers' ([`crate::llm_providers::ResolveError`]
/// and the endpoint checks); anything else as it is.
pub fn error_text(locale: Locale, error: &str) -> String {
    match MESSAGES.iter().find(|known| **known == error) {
        Some(known) => gettext(locale, known).into_owned(),
        None => crate::llm_providers::i18n::error_text(locale, error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/remote-transcription/i18n"
    );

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
        let text = std::fs::read_to_string(format!("{FOLDER}/remote-transcription.pot")).unwrap();
        entries(&text, true)
    }

    #[test]
    fn every_language_translates_every_string() {
        let strings = template();
        assert!(strings.len() > 20, "{} strings", strings.len());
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
    fn every_string_asked_for_is_in_the_template() {
        let strings = template();
        for message in MESSAGES
            .iter()
            .chain(&[crate::ui::settings::transcription::TITLE])
        {
            assert!(strings.iter().any(|known| known == message), "{message:?}");
        }
        let sources = [
            include_str!("../ui/settings/transcription.rs"),
            include_str!("../ui/auto_transcribe.rs"),
            include_str!("../ui/conversation/transcription.rs"),
        ];
        for source in sources {
            let shipped = source.split("#[cfg(test)]\nmod tests").next().unwrap();
            for call in ["gettext(", "translated("] {
                for (at, _) in shipped.match_indices(call) {
                    // The literal after the locale argument, if there is one.
                    let rest = &shipped[at + call.len()..];
                    let Some(comma) = rest.find(',') else {
                        continue;
                    };
                    let after = rest[comma + 1..].trim_start();
                    let Some(literal) = after.strip_prefix('"') else {
                        continue;
                    };
                    let text = &literal[..literal.find('"').unwrap()];
                    assert!(
                        strings.iter().any(|known| known == text),
                        "{text:?} is not in the template"
                    );
                }
            }
        }
    }

    #[test]
    fn the_catalogs_are_read_with_the_providers_and_the_apps() {
        assert_eq!(gettext(Locale::English, "Transcription"), "Transcription");
        assert_eq!(
            gettext(Locale::PortugueseBrazil, "Transcription"),
            "Transcrição"
        );
        assert_eq!(
            gettext(Locale::PortugueseBrazil, "API key"),
            crate::llm_providers::i18n::gettext(Locale::PortugueseBrazil, "API key")
        );
        assert_eq!(
            error_text(Locale::PortugueseBrazil, super::super::NOT_CONFIGURED),
            "Escolha um provedor para a transcrição em Configurações."
        );
        // Settings > Providers' messages, as `resolve` reports them.
        assert_eq!(
            error_text(
                Locale::PortugueseBrazil,
                crate::llm_providers::ResolveError::NoKey.message()
            ),
            crate::llm_providers::i18n::error_text(
                Locale::PortugueseBrazil,
                crate::llm_providers::NO_KEY
            )
        );
        assert_ne!(
            error_text(Locale::German, crate::llm_providers::UNKNOWN),
            crate::llm_providers::UNKNOWN
        );
        assert_eq!(
            error_text(Locale::German, "Transcription failed with HTTP 500"),
            "Transcription failed with HTTP 500"
        );
    }
}
