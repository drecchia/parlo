//! External tools' interface strings.
//!
//! They live in catalogs of their own, `assets/external-tools/i18n/`, in the
//! app's format (gettext PO, one file per language the app offers), compiled
//! at build time by the same fastframe-i18n compiler as the app's
//! (`build.rs`). They are kept apart from `assets/i18n/` because upstream
//! regenerates those catalogs on every release: the fork's entries there
//! would conflict on every sync. A string missing here falls back to the
//! app's catalog, then to English, and every result is rebranded like any
//! other text.

use std::borrow::Cow;

use crate::i18n::Locale;

include!(concat!(env!("OUT_DIR"), "/external_tools/catalogs.rs"));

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
pub fn tr(locale: Locale, source: &'static str) -> Cow<'static, str> {
    let own = fastframe_i18n::gettext(Catalog(locale), source);
    if own.as_ref() != source {
        return crate::brand::rebrand(own);
    }
    crate::i18n::gettext(locale, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/external-tools/i18n");

    /// The `msgid`s of a catalog with a non-empty `msgstr`, or of the template.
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
        entries(
            &std::fs::read_to_string(format!("{FOLDER}/external-tools.pot")).unwrap(),
            true,
        )
    }

    #[test]
    fn every_language_translates_every_string() {
        let strings = template();
        assert!(!strings.is_empty());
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
        let sources = [
            include_str!("../ui/tool_mentions.rs"),
            include_str!("../app/tool_mentions.rs"),
        ];
        let mut asked = 0;
        for source in sources {
            for (at, _) in source.match_indices("tr(locale, \"").chain(
                source
                    .match_indices("tr(self.locale, \"")
                    .chain(source.match_indices("tr(app.locale, \"")),
            ) {
                let rest = &source[at..];
                let rest = &rest[rest.find('"').unwrap() + 1..];
                let text = &rest[..rest.find('"').unwrap()];
                // A literal continued over lines is checked by its words.
                let text = text.split('\\').next().unwrap();
                asked += 1;
                assert!(
                    strings.iter().any(|known| known.starts_with(text)),
                    "{text:?} is not in the template"
                );
            }
        }
        assert!(asked >= 6, "{asked} strings asked for");
        // Asked for through a constant, or by a call spread over lines.
        for text in [
            "Allow tool mentions",
            "Mentions to External tools are allowed: people here can make a tool answer in your name",
            "People in these chats can mention the tools checked for them, if the tool has Answer on, and its answer is sent to them in your name. Check tools in Allow tool mentions, in the chat's menu in the chat list or the chat header.",
        ] {
            assert!(strings.iter().any(|known| known == text), "{text:?}");
        }
    }

    #[test]
    fn the_catalogs_are_read_through_the_apps_gettext() {
        assert_eq!(
            tr(Locale::English, "Allow tool mentions"),
            "Allow tool mentions"
        );
        assert_eq!(
            tr(Locale::PortugueseBrazil, "Allow tool mentions"),
            "Permitir menções a ferramentas"
        );
        assert_eq!(
            tr(Locale::PortugueseBrazil, "{chat} can no longer ask {tool}"),
            "{chat} não pode mais acionar {tool}"
        );
        // A string of the app's own comes from the app's catalog.
        assert_eq!(
            tr(Locale::PortugueseBrazil, "Turn off"),
            crate::i18n::gettext(Locale::PortugueseBrazil, "Turn off")
        );
    }
}
