//! This feature's translations.
//!
//! Its strings live in catalogs of their own, `assets/call-transcription/i18n/`,
//! in the app's format (gettext PO, one file per language the app offers),
//! compiled at build time by the same fastframe-i18n compiler as the app's
//! (`build.rs`) and looked up by the same `gettext`. They are kept apart from
//! `assets/i18n/` because upstream regenerates those catalogs on every
//! release: a fork's entries there would conflict on every sync. A string
//! this feature shares with the app falls back to the app's catalog, and the
//! result is rebranded like every other text.

use std::borrow::Cow;

use crate::i18n::Locale;

include!(concat!(env!("OUT_DIR"), "/call_transcription/catalogs.rs"));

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
pub fn tr(locale: Locale, source: &'static str) -> Cow<'static, str> {
    let own = fastframe_i18n::gettext(Catalog(locale), source);
    if own.as_ref() != source {
        return crate::brand::rebrand(own);
    }
    crate::i18n::gettext(locale, source)
}

/// [`tr`] under gettext's name: the worker's toasts are checked to be asked
/// for through a `gettext` (`every_toast_the_worker_writes_is_asked_for_in_its_language`).
pub fn gettext(locale: Locale, source: &'static str) -> Cow<'static, str> {
    tr(locale, source)
}

/// The title of Settings > Providers, as that section shows it, so a search
/// for it finds the section.
pub fn providers_section(locale: Locale) -> Cow<'static, str> {
    crate::llm_providers::i18n::gettext(locale, "Providers")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/call-transcription/i18n"
    );

    /// The `msgid`s of a catalog with a non-empty `msgstr`, or of the template.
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
    fn every_language_translates_every_string() {
        let template = std::fs::read_to_string(format!("{FOLDER}/call-transcription.pot")).unwrap();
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
    fn the_catalogs_are_read_through_the_apps_gettext() {
        assert_eq!(
            tr(Locale::English, "Audio transcription"),
            "Audio transcription"
        );
        assert_eq!(
            tr(Locale::PortugueseBrazil, "Audio transcription"),
            "Transcrição de áudio"
        );
        assert_eq!(
            tr(Locale::German, "Recorded calls"),
            "Aufgezeichnete Anrufe"
        );
        // A string of the app's own comes from the app's catalog.
        assert_eq!(
            tr(Locale::PortugueseBrazil, "Cancel"),
            crate::i18n::gettext(Locale::PortugueseBrazil, "Cancel")
        );
    }
}
