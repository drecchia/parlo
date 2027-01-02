//! The words Parlo itself shows about plugins, in the reader's language.
//!
//! They live in `assets/plugins/i18n/`, one flat `{ "source": "translation" }`
//! a language, as a plugin's own do: upstream regenerates its catalogs on
//! every release, and the fork's entries there would conflict each time.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use super::manifest::{Package, fault};
use crate::i18n::Locale;

type Words = HashMap<String, String>;

/// `source` in the reader's language, or as it is.
pub fn fork_tr(locale: Locale, source: &'static str) -> Cow<'static, str> {
    words(locale)
        .and_then(|words| words.get(source))
        .map_or(Cow::Borrowed(source), |text| Cow::Borrowed(text.as_str()))
}

/// The same for a source only known when Parlo runs; none without one.
pub fn fork_words(locale: Locale, source: &str) -> Option<&'static str> {
    words(locale)?.get(source).map(String::as_str)
}

fn words(locale: Locale) -> Option<&'static Words> {
    static PORTUGUESE: OnceLock<Words> = OnceLock::new();
    match locale {
        Locale::PortugueseBrazil => Some(
            PORTUGUESE.get_or_init(|| read(include_str!("../../assets/plugins/i18n/pt-BR.json"))),
        ),
        // English, and what has no translation yet.
        _ => None,
    }
}

fn read(json: &str) -> Words {
    serde_json::from_str(json).unwrap_or_else(|error| {
        log::error!("a catalog of the plugins page is damaged: {error}");
        Words::new()
    })
}

/// The names a plugin's `i18n/` may use for `locale`, the closest first.
pub fn codes(locale: Locale) -> &'static [&'static str] {
    match locale {
        Locale::English => &["en"],
        Locale::PortugueseBrazil => &["pt-BR", "pt", "en"],
        Locale::PortuguesePortugal => &["pt-PT", "pt", "en"],
        Locale::German => &["de", "en"],
        Locale::Spanish => &["es", "en"],
        Locale::Italian => &["it", "en"],
        Locale::French => &["fr", "en"],
        Locale::Russian => &["ru", "en"],
        Locale::Ukrainian => &["uk", "en"],
        Locale::ChineseSimplified => &["zh-Hans", "zh", "en"],
        Locale::ChineseTraditional => &["zh-Hant", "zh", "en"],
        // English for a language upstream adds later, until it is here.
        _ => &["en"],
    }
}

/// A plugin's name and what it does, as its author wrote them and in the
/// languages of its `i18n/`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Titles {
    pub name: String,
    pub description: String,
    names: BTreeMap<String, String>,
    descriptions: BTreeMap<String, String>,
}

impl Titles {
    pub fn new(name: &str, description: &str) -> Self {
        Self {
            name: name.to_owned(),
            description: description.to_owned(),
            ..Self::default()
        }
    }

    /// Adds what it is called in another language, checked before.
    pub fn translate(&mut self, locale: String, name: Option<String>, description: Option<String>) {
        if let Some(name) = name.filter(|name| *name != self.name) {
            self.names.insert(locale.clone(), name);
        }
        if let Some(text) = description.filter(|text| *text != self.description) {
            self.descriptions.insert(locale, text);
        }
    }

    pub fn of(package: &Package) -> Self {
        let manifest = &package.manifest;
        Self {
            names: in_each(package, &manifest.name, 60),
            descriptions: in_each(package, &manifest.description, 300),
            ..Self::new(&manifest.name, &manifest.description)
        }
    }

    pub fn name(&self, locale: Locale) -> &str {
        first(&self.names, locale).unwrap_or(&self.name)
    }

    /// The same, with the author's own beside it: by that one a person knows
    /// whose plugin it is.
    pub fn both_names(&self, locale: Locale) -> Cow<'_, str> {
        match first(&self.names, locale) {
            Some(name) => format!("{name} ({})", self.name).into(),
            None => self.name.as_str().into(),
        }
    }

    pub fn description(&self, locale: Locale) -> &str {
        first(&self.descriptions, locale).unwrap_or(&self.description)
    }

    /// Whether both go by the same name in every language.
    pub fn is_called_the_same(&self, other: &Self) -> bool {
        self.name == other.name && self.names == other.names
    }
}

/// `source` in the languages of the package, where the text there keeps the
/// rules the manifest's own has to follow.
fn in_each(package: &Package, source: &str, most: usize) -> BTreeMap<String, String> {
    let texts = package.translations.iter();
    texts
        .filter_map(|(locale, texts)| {
            let text = texts.get(source)?.trim();
            let fits = text.chars().count() <= most && fault(text).is_none();
            (fits && text != source).then(|| (locale.clone(), text.to_owned()))
        })
        .collect()
}

/// What the settings of a plugin that is not on yet are called, by key.
#[derive(Clone, Debug, Default)]
pub struct Labels(BTreeMap<String, (String, BTreeMap<String, String>)>);

impl Labels {
    pub fn of(package: &Package) -> Self {
        let settings = package.manifest.settings.iter();
        Self(
            settings
                .map(|setting| {
                    let each = in_each(package, &setting.label, 100);
                    (setting.key.clone(), (setting.label.clone(), each))
                })
                .collect(),
        )
    }

    /// The same without translations.
    #[cfg(any(test, feature = "demo"))]
    pub fn plain(manifest: &super::manifest::Manifest) -> Self {
        let settings = manifest.settings.iter();
        Self(
            settings
                .map(|setting| {
                    let label = (setting.label.clone(), BTreeMap::new());
                    (setting.key.clone(), label)
                })
                .collect(),
        )
    }

    pub fn get<'a>(&'a self, locale: Locale, key: &'a str) -> &'a str {
        self.0
            .get(key)
            .map_or(key, |(label, each)| first(each, locale).unwrap_or(label))
    }
}

fn first(texts: &BTreeMap<String, String>, locale: Locale) -> Option<&str> {
    codes(locale)
        .iter()
        .find_map(|code| texts.get(*code))
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::super::manifest::{Source, unpack};
    use super::*;

    #[test]
    fn a_translated_title_leaves_the_authors_name_in_sight_and_forges_no_line() {
        let packed = include_bytes!("../../tests/fixtures/plugins/parlo.sample-0.0.1.parlo-plugin");
        let mut package = unpack(packed, Source::Development).unwrap();
        let name = package.manifest.name.clone();
        let mut call = |locale: &str, title: &str| {
            let texts = package.translations.entry(locale.into()).or_default();
            texts.insert(name.clone(), title.into());
        };
        call("pt-BR", "Amostra");
        call("de", "Muster\nComes with Parlo");
        call("fr", "\u{202e}elpmaxE");
        let titles = Titles::of(&package);
        let pt = Locale::PortugueseBrazil;
        assert_eq!(titles.name(pt), "Amostra");
        assert_eq!(titles.both_names(pt), "Amostra (Sample)");
        for locale in [Locale::German, Locale::French, Locale::English] {
            assert_eq!(titles.both_names(locale), "Sample");
        }
        let plain = Titles::new(&name, &package.manifest.description);
        assert!(!titles.is_called_the_same(&plain));
    }

    #[test]
    fn the_catalog_can_be_read_and_the_rest_stays_in_english() {
        let words = words(Locale::PortugueseBrazil).unwrap();
        assert!(words.len() > 20);
        assert_eq!(fork_tr(Locale::German, "Plugins"), "Plugins");
    }

    #[test]
    fn the_consent_calls_a_setting_what_the_page_calls_it() {
        let packed = include_bytes!("../../tests/fixtures/plugins/parlo.sample-0.0.1.parlo-plugin");
        let mut package = unpack(packed, Source::Development).unwrap();
        package.manifest = super::super::manifest::tests::with(
            "[[settings]]\nkey = \"on\"\nlabel = \"Checks\"\ntype = \"bool\"",
        )
        .unwrap();
        let mut call = |locale: &str, label: &str| {
            let texts = package.translations.entry(locale.into()).or_default();
            texts.insert("Checks".into(), label.into());
        };
        call("pt-BR", "Verifica");
        call("de", "Pr\u{fc}ft\nalles");
        let labels = Labels::of(&package);
        assert_eq!(labels.get(Locale::PortugueseBrazil, "on"), "Verifica");
        for locale in [Locale::German, Locale::English] {
            assert_eq!(labels.get(locale, "on"), "Checks");
        }
    }

    #[test]
    fn why_no_plugin_is_on_is_said_in_portuguese_too() {
        use super::super::install::registry::Trouble;
        use super::super::source::Trouble as OfSource;
        let why = String::new;
        for trouble in [
            Trouble::Damaged(why()),
            Trouble::Newer(2),
            Trouble::Unreadable(why()),
            Trouble::Unwritable(why()),
        ] {
            let source = trouble.words().0;
            let said = fork_words(Locale::PortugueseBrazil, source);
            assert!(said.is_some_and(|said| said.contains("{why}")), "{source}");
        }
        for trouble in [
            OfSource::NoBranch,
            OfSource::Nothing,
            OfSource::Changing,
            OfSource::Damaged,
            OfSource::BadSignature,
            OfSource::Unsigned,
            OfSource::NewerList,
            OfSource::Older,
            OfSource::AnotherSigner,
            OfSource::OfficialIds,
            OfSource::AnotherPackage,
        ] {
            let source = trouble.words();
            assert!(
                fork_words(Locale::PortugueseBrazil, source).is_some(),
                "{source}"
            );
        }
    }
}
