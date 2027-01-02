//! Pages of `--demo-page` for plugins: made-up ones, drawn as real ones are,
//! with no package, no thread and no file behind them.

use std::collections::BTreeMap;
use std::sync::Arc;

use semver::Version;
use serde_json::json;

use super::authorize::Scope;
use super::consent::{Consent, Sharing};
use super::doors::{Closed, Fault, State as Door};
use super::host::files::{Listing, Question, Row};
use super::host::market::{Group, Have, Item};
use super::host::updates::{Followed, Sweep, Waiting};
use super::host::{Dialog, News, Shared, shown};
use super::install::bundled::Offer;
use super::install::registry::Origin;
use super::install::{Asks, Look, Why, starts_at_once};
use super::legacy;
use super::manifest::{self, Manifest, SettingType, Source};
use super::outbox::{Finding, Level, State, Ticket};
use super::pacing::Stop;
use super::source::list::{Icon, List, Standing};
use super::source::{OFFICIAL_NAME, Place, Trouble};
use super::types::{Keep, MessageRef, UiKey};
use super::ui::{Anchor, tree};
use crate::app::App;
use crate::i18n::Locale;
use crate::llm_providers;
use crate::llm_providers::keys::{self, Status};
use crate::model::{Action, Content};
use crate::plugins::text::{Labels, Titles};
use crate::ui::settings::plugins::{At, market as market_page, page};

const COUNTER: &str = r#"
manifest = 1
id = "parlo.sample"
name = "Sample"
version = "0.0.1"
description = "Counts your clicks on a message and shows the number under it."
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[contributes.message-menu]]
id = "count"

[[contributes.message-band]]
id = "clicks"
"#;

const NOTES: &str = r#"
manifest = 1
id = "example.voice-notes"
name = "Voice notes"
version = "1.2.0"
description = "Turns voice messages into text through a provider you choose."
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[capabilities]]
kind = "llm:use"

[[provides]]
type = "parlo.transcript"

[[events]]
event = "message.stored"
when = { setting = "auto", kinds = ["audio"], from-me = false }

[[settings]]
key = "provider"
type = "provider"
scope = "app"
label = "Provider"
description = "Voice messages are sent to the provider you choose."

[[settings]]
key = "model"
type = "string"
scope = "app"
default = ""
label = "Model"
description = "The provider's transcription model. Empty uses whisper-1."

[[settings]]
key = "auto"
type = "bool"
scope = "app"
overrides = "chat"
default = false
enabled-when = "provider"
label = "Transcribe new voice messages"
description = "While off, you can turn it on for single chats in their info."

[[hooks]]
stage = "guard@1"
kinds = ["text", "edit", "media"]
timeout = 30
on-error = { setting = "auto" }

[[contributes.message-band]]
id = "transcript"
when = { kinds = ["audio"] }

[[contributes."ticket-band@1"]]
id = "held"

[[contributes.message-menu]]
id = "transcribe"
when = { kinds = ["audio"] }
"#;

/// The package the `plugins-package` pages are of: a `.parlo-plugin` file.
const PACKAGE: &str = "PARLO_DEMO_PACKAGE";

/// Shows `part`: `plugins-page`, `plugins-market` (the same page with newer
/// versions and the repositories open; with `-menu` after it also the menu of a
/// row), its pages `plugins-configure` (`plugins-unsaved` with the question
/// about what is not saved), `plugins-own-switch` (two that are off since an
/// update), `plugins-repositories` and
/// `plugins-order`, `plugins-ask`, `plugins-ask-github`,
/// `plugins-chat`, `plugins-menu`, `plugins-held`, `plugins-dialog` or
/// `plugins-info`, or the menu of a chat (`plugins-many-5`, with 5 plugins on,
/// up to 40; `plugins-many-header-5` from the chat's header and
/// `plugins-many-message-5` of a message), in the dark
/// theme with `-dark` after it, and in Portuguese with `-pt` or in English with
/// `-en` after that, whatever the system speaks, or in Hebrew with `-he`, which
/// reads from the right. The
/// `plugins-package` pages show a real package, named in `PARLO_DEMO_PACKAGE`:
/// its settings, with `-ask` its consent for who used the feature before, with
/// `-fault` a listener that could not start, with `-closed` one that stays
/// closed (`-closed-row` in the list), with `-open` the question before it
/// is opened to the network, with `-pace` the question before
/// the pace goes off, with `-stopped` or `-refused` that nothing leaves and why,
/// with `-notice` the recording notice, and with `-call`
/// beside `call-active` or `call-strip` how a call says that it listens.
pub fn demo(app: &mut App, part: &str) {
    let part = match part.strip_suffix("-pt") {
        Some(rest) => {
            app.locale = Locale::PortugueseBrazil;
            rest
        }
        None => match part.strip_suffix("-en") {
            Some(rest) => {
                app.locale = Locale::English;
                rest
            }
            None => match part.strip_suffix("-he") {
                Some(rest) => {
                    app.locale = Locale::Hebrew;
                    rest
                }
                None => part,
            },
        },
    };
    let part = match part.strip_suffix("-dark") {
        Some(rest) => {
            app.settings.theme = crate::settings::ThemeChoice::Dark;
            rest
        }
        None => part,
    };
    let shared = app.plugins.demo_host();
    let read = |text| match manifest::parse(text, Source::Development) {
        Ok(manifest) => Some(manifest),
        Err(problem) => {
            log::error!("a demo's plugin is wrong: {problem}");
            None
        }
    };
    let (Some(counter), Some(notes)) = (read(COUNTER), read(NOTES)) else {
        return;
    };
    keys::use_memory_store();
    app.settings.llm_providers = llm_providers::demo_providers();
    if let Some(provider) = app.settings.llm_providers.first() {
        let saved = Status::Saved {
            origin: provider.origin(),
        };
        keys::set_status_for_demo(&provider.id, Some(saved));
        shared.save_for_demo(&notes.id, "provider", provider.id.as_str());
    }
    if let Some(part) = part.strip_prefix("plugins-package") {
        return package(app, &shared, part);
    }
    match part {
        "plugins-market" => market(app, &shared, notes, At::List, None),
        "plugins-market-menu" => market(app, &shared, notes, At::List, Some("parlo.calc")),
        "plugins-configure" => {
            let at = At::Plugin(notes.id.clone());
            market(app, &shared, notes, at, None);
        }
        "plugins-unsaved" => {
            let id = notes.id.clone();
            market(app, &shared, notes, At::List, None);
            page::ask_for_demo(app, &id);
        }
        "plugins-own-switch" => {
            market(app, &shared, notes, At::List, None);
            let rows = &mut app.plugins.listing.rows;
            rows.truncate(3);
            for row in &mut *rows {
                row.followed = None;
            }
            for row in &mut rows[1..] {
                row.off = Some(Why::OwnSwitch);
            }
            rows[2].checks = vec!["Texts you send"];
        }
        part if part.starts_with("plugins-many-") => {
            let part = part.trim_start_matches("plugins-many-");
            let (menu, count) = part.rsplit_once('-').unwrap_or(("", part));
            many(app, &shared, count.parse().unwrap_or(MANY.len()));
            match menu {
                "header" => app.open_header_menu = app.open_chat.clone(),
                "message" => app.open_message_menu = app.open_chat.clone().zip(voice(app)),
                _ => app.open_chat_menu = app.chats.first().map(|chat| chat.id.clone()),
            }
        }
        "plugins-repositories" => market(app, &shared, notes, At::Repositories, None),
        "plugins-order" => market(app, &shared, notes, At::Order, None),
        "plugins-page" | "plugins-ask" | "plugins-ask-github" => {
            page::show_for_demo(app, At::List);
            if part == "plugins-ask" || part == "plugins-ask-github" {
                let mut question = question(&notes);
                let place = Place::parse("https://github.com/ada/voice-notes");
                if part == "plugins-ask-github"
                    && let Ok(place) = place
                {
                    question.origin = Origin::GitHub(place);
                }
                app.plugins.question = Some(Box::new(question));
            }
            let row = |manifest: &Manifest, origin, off| Row {
                id: manifest.id.clone(),
                look: Look {
                    titles: Titles::new(&manifest.name, &manifest.description),
                    ..Look::default()
                },
                version: manifest.version.clone(),
                origin,
                listed: false,
                waiting: None,
                followed: None,
                off,
                scope: Scope::EveryAccount,
                locked_chats: Some(false),
                may: Consent::of(manifest).lines(),
                checks: Vec::new(),
                sharing: Consent::of(manifest).sharing(),
            };
            let offer = |id: &str, name: &str, description: &str| Offer {
                id: id.into(),
                titles: Titles::new(name, description),
                version: Version::new(1, 0, 0),
                icon: None,
            };
            let mut counter = row(&counter, Origin::Official, None);
            counter.waiting = Some((Version::new(0, 1, 0), Asks::Wider));
            let place = Place::parse("https://github.com/ada/voice-notes");
            let place = place.map_or(Origin::Local, Origin::GitHub);
            let mut voice = row(&notes, place, None);
            voice.followed = Some(Followed {
                waiting: Some(Waiting::Consent {
                    version: Version::new(2, 0, 0),
                    more: vec!["Run whenever a message is received or sent"],
                    renamed: false,
                }),
                before: Some(Version::new(1, 1, 0)),
                ..Followed::default()
            });
            let development = Origin::Development("counter-2".into());
            let mut mine = Row {
                id: "example.mine".into(),
                look: named("My plugin"),
                off: Some(Why::Disabled),
                origin: development,
                ..counter.clone()
            };
            mine.waiting = None;
            let tools = Row {
                id: "parlo.external-tools".into(),
                look: named("External tools"),
                sharing: Sharing {
                    consumes: ["parlo.transcript".to_owned()].into(),
                    ..Sharing::default()
                },
                waiting: None,
                ..counter.clone()
            };
            app.plugins.listing = Listing {
                rows: vec![counter, voice, tools, mine],
                offers: vec![
                    offer(
                        "parlo.tone-guard",
                        "Tone guard",
                        "Checks each text you send against your communication scenario before it leaves.",
                    ),
                    offer(
                        "parlo.translation",
                        "Translation",
                        "Translates messages, and what you write, through a provider you choose.",
                    ),
                ],
                development: vec!["weather".into()],
                ..Listing::default()
            };
            shared.show_for_demo(notes, BTreeMap::new());
        }
        _ => {
            shared.show_for_demo(counter, BTreeMap::new());
            shared.show_for_demo(notes, BTreeMap::new());
            draw(app, &shared);
            if part == "plugins-menu" {
                app.open_message_menu = app.open_chat.clone().zip(voice(app));
            }
            if part == "plugins-held"
                && let Some(chat) = app.open_chat.clone()
            {
                held(app, &shared, &chat);
            }
            if part == "plugins-dialog" {
                versions(&shared);
            }
            if part == "plugins-info"
                && let Some(chat) = app.open_chat.clone()
            {
                app.actions.push(Action::OpenInfo(chat));
            }
        }
    }
}

/// Id, name, what it does, both in Portuguese, its icon's shapes, and whether
/// it is experimental.
type MadeUp<'a> = (&'a str, &'a str, &'a str, [&'a str; 2], &'a str, bool);

fn named(name: &str) -> Look {
    Look {
        titles: Titles::new(name, ""),
        ..Look::default()
    }
}

/// An index, as a repository publishes it, of plugins made up here.
fn list(name: &str, plugins: &[MadeUp<'_>]) -> Option<List> {
    let plugins: Vec<_> = plugins
        .iter()
        .map(|(id, name, description, pt, shapes, experimental)| {
            let icon = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{shapes}</svg>"#
            );
            json!({
                "id": id, "name": name, "description": description,
                "i18n": {"pt-BR": {"name": pt[0], "description": pt[1]}},
                "icon": icon, "experimental": experimental,
                "versions": [{
                    "version": "0.1.0", "api": manifest::API.to_string(),
                    "file": format!("{id}-0.1.0.parlo-plugin"),
                    "size": 1, "sha256": "0".repeat(64),
                }],
            })
        })
        .collect();
    let index = json!({"format": 1, "name": name, "serial": 1, "plugins": plugins});
    let list = List::parse(index.to_string().as_bytes(), Standing::Nobody);
    list.inspect_err(|why| log::error!("a demo's list is wrong: {why:?}"))
        .ok()
}

/// The page with a list of updates and two repositories, at one of its places
/// and perhaps with the menu of a row.
fn market(app: &mut App, shared: &Shared, notes: Manifest, at: At, menu: Option<&str>) {
    page::show_for_demo(app, at);
    let official = list(
        OFFICIAL_NAME,
        &[
            (
                "parlo.calc",
                "Calculator",
                "Works out a sum you type after = and offers the result.",
                [
                    "Calculadora",
                    "Faz a conta que você digita depois de = e oferece o resultado.",
                ],
                r#"<rect width="16" height="20" x="4" y="2" rx="2"/><path d="M8 6h8M16 14v4M16 10h.01M12 10h.01M8 10h.01M12 14h.01M8 14h.01M12 18h.01M8 18h.01"/>"#,
                false,
            ),
            (
                "parlo.scam-shield",
                "Scam shield",
                "Warns you, by rules on this computer, of messages that look like a scam.",
                [
                    "Escudo contra golpes",
                    "Avisa, por regras neste computador, de mensagens que parecem golpe.",
                ],
                r#"<path d="M20 13c0 5-3.500 7.500-7.660 8.950a1 1 0 0 1-.670-.010C7.500 20.500 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.500-1.200 6.240-2.720a1.170 1.170 0 0 1 1.520 0C14.510 3.810 17 5 19 5a1 1 0 0 1 1 1z"/><path d="M12 8v4M12 16h.01"/>"#,
                true,
            ),
            (
                "parlo.time-zones",
                "Time zones",
                "Shows what time it is where the other person is.",
                [
                    "Fusos horários",
                    "Mostra que horas são onde a outra pessoa está.",
                ],
                r#"<circle cx="12" cy="12" r="10"/><path d="M12 6v6l4 2"/>"#,
                false,
            ),
        ],
    );
    let other = list(
        "Ada's plugins",
        &[(
            "ada.reminders",
            "Reminders",
            "Brings a message back at the time you pick.",
            [
                "Lembretes",
                "Traz uma mensagem de volta na hora que você escolher.",
            ],
            r#"<path d="M10.268 21a2 2 0 0 0 3.464 0M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .740-1.673C19.410 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326"/>"#,
            false,
        )],
    );
    let now = crate::util::now();
    let icons: BTreeMap<String, Icon> = official
        .iter()
        .chain(&other)
        .flat_map(|list| &list.plugins)
        .filter_map(|plugin| Some((plugin.id.clone(), plugin.icon.clone()?)))
        .collect();
    let group = |list: List, place: Place, official, signed| Group {
        official,
        signed,
        name: list.name,
        seen: Some(now - 600),
        looking: false,
        trouble: (!official).then_some(Trouble::NoAnswer),
        items: list
            .plugins
            .into_iter()
            .enumerate()
            .map(|(at, plugin)| Item {
                version: (at != 2).then(|| Version::new(0, 1, 0)),
                have: if at == 0 && official {
                    Have::Yes
                } else {
                    Have::Not
                },
                id: plugin.id,
                titles: plugin.titles,
                icon: plugin.icon,
                experimental: plugin.experimental,
                trouble: None,
            })
            .collect(),
        place,
    };
    let (Some(official), Some(other), Ok(ada)) = (
        official,
        other,
        Place::parse("https://github.com/ada/parlo-plugins"),
    ) else {
        return;
    };
    // What it is called and what it does, each also in Portuguese.
    let row = |id: &str, names: [&str; 2], does: [&str; 2], version, followed| {
        let mut titles = Titles::new(names[0], does[0]);
        titles.translate("pt-BR".into(), Some(names[1].into()), Some(does[1].into()));
        Row {
            id: id.into(),
            look: Look {
                titles,
                icon: icons.get(id).cloned(),
                ..Look::default()
            },
            version,
            origin: Origin::Official,
            listed: true,
            waiting: None,
            followed: Some(followed),
            off: None,
            scope: Scope::EveryAccount,
            locked_chats: Some(false),
            may: Vec::new(),
            checks: Vec::new(),
            sharing: Sharing::default(),
        }
    };
    let update = |version| Followed {
        waiting: Some(Waiting::Update(version)),
        ..Followed::default()
    };
    let mut voice = row(
        &notes.id,
        ["Voice notes", "Notas de voz"],
        [
            "Turns voice messages into text through a provider you choose.",
            "Transforma mensagens de voz em texto por um provedor que você escolhe.",
        ],
        Version::new(1, 2, 0),
        Followed {
            waiting: Some(Waiting::Consent {
                version: Version::new(2, 0, 0),
                more: vec!["Run whenever a message is received or sent"],
                renamed: false,
            }),
            before: Some(Version::new(1, 1, 0)),
            ..Followed::default()
        },
    );
    voice.origin = Origin::GitHub(ada.clone());
    voice.may = Consent::of(&notes).lines();
    voice.look.settings = Labels::plain(&notes);
    let one = Version::new(0, 1, 0);
    let mut letters = row(
        "example.letters",
        ["Letters", "Cartas"],
        [
            "Writes long messages with you.",
            "Escreve mensagens longas com você.",
        ],
        one.clone(),
        Followed::default(),
    );
    (letters.origin, letters.listed, letters.followed) = (Origin::Local, false, None);
    letters.off = Some(Why::Disabled);
    app.plugins.listing = Listing {
        rows: vec![
            row(
                "parlo.calc",
                ["Calculator", "Calculadora"],
                [
                    "Works out a sum you type after = and offers the result.",
                    "Faz a conta que você digita depois de = e oferece o resultado.",
                ],
                one.clone(),
                update(Version::new(0, 2, 0)),
            ),
            row(
                "parlo.tldr",
                ["TL;DR", "Resumo"],
                [
                    "Sums up what you did not read in a chat.",
                    "Resume o que você não leu em uma conversa.",
                ],
                one.clone(),
                update(Version::new(0, 1, 1)),
            ),
            row(
                "parlo.typo-fix",
                ["Typo fix", "Corretor"],
                [
                    "Shows the typing mistakes of a text before you send it.",
                    "Mostra os erros de digitação de um texto antes de você enviar.",
                ],
                one,
                Followed {
                    trouble: Some(Trouble::AnotherPackage),
                    ..Followed::default()
                },
            ),
            voice,
            letters,
        ],
        sweep: Some(Sweep { places: 2, left: 0 }),
        market: Arc::new(vec![
            group(official, Place::official(), true, false),
            group(other, ada, false, true),
        ]),
        ..Listing::default()
    };
    market_page::open_for_demo(menu);
    shared.show_for_demo(notes, BTreeMap::new());
}

/// A real package, as it is on its page or in the questions about it.
fn package(app: &mut App, shared: &Arc<Shared>, part: &str) {
    let read = std::env::var_os(PACKAGE).and_then(|path| std::fs::read(path).ok());
    let Some(Ok(package)) = read.map(|bytes| manifest::unpack(&bytes, Source::Official)) else {
        log::error!("{PACKAGE} names no package that can be read");
        return;
    };
    let (manifest, titles) = (package.manifest.clone(), Titles::of(&package));
    if part == "-call" {
        shared
            .audio
            .heard_for_demo(1, vec![package.manifest.id.clone()]);
        shared.show_for_demo(manifest, package.translations);
        return;
    }
    let at = if part == "-closed-row" {
        At::List
    } else {
        At::Plugin(manifest.id.clone())
    };
    page::show_for_demo(app, at);
    if part == "-ask" {
        let old = legacy::app::Old {
            app: json!({
                "http_api": true, "mcp_server": true, "mcp_allow_write": true,
                "call_transcription": {"enabled": true},
            }),
            ..Default::default()
        };
        let waiting = legacy::jobs::Waiting {
            go: 12,
            locked: 1,
            old: 3,
        };
        let has_waiting = manifest.id == legacy::jobs::PLUGIN;
        let mut brings = legacy::left_to(&manifest.id).map_or_else(Vec::new, |feature| {
            legacy::app::brings(
                feature,
                &old,
                starts_at_once(&manifest),
                &app.settings.llm_providers,
                0,
                0,
            )
        });
        if has_waiting {
            brings.extend(legacy::jobs::told(waiting, false));
        }
        app.plugins.question = Some(Box::new(Question {
            titles,
            origin: Origin::Official,
            settings: Labels::of(&package),
            locked_chats: (!Consent::of(&manifest).has_door()).then_some(true),
            brings,
            has_waiting,
            ..question(&manifest)
        }));
        return;
    }
    app.plugins.listing = Listing {
        rows: vec![Row {
            id: manifest.id.clone(),
            look: Look {
                titles,
                icon: Icon::of_package(&package),
                settings: Labels::of(&package),
            },
            version: manifest.version.clone(),
            origin: Origin::Official,
            listed: false,
            waiting: None,
            followed: None,
            off: None,
            scope: Scope::EveryAccount,
            locked_chats: Some(false),
            may: Consent::of(&manifest).lines(),
            checks: Vec::new(),
            sharing: Consent::of(&manifest).sharing(),
        }],
        ..Listing::default()
    };
    for setting in &manifest.settings {
        let on = match (&setting.kind, part) {
            (SettingType::Bool, _) if Some(&*setting.key) != manifest.hears_with() => true,
            (SettingType::Bool, "") => true,
            _ => continue,
        };
        shared.save_for_demo(&manifest.id, &setting.key, on);
    }
    let home = std::path::Path::new("C:/Users/ada/Documents");
    let long = home.join("The Analytical Engine and everything said of it/Calls with Charles");
    for setting in &manifest.settings {
        if setting.kind == SettingType::Folder {
            let granted = json!({"now": long, "also": [home.join("Calls of 1843"), long]});
            shared.save_for_demo(&manifest.id, &setting.key, granted);
        }
    }
    let state = match part {
        "-fault" => Some(Door::Failed(Fault::Taken)),
        "-closed" | "-closed-row" => Some(Door::Closed(Closed::AsBefore)),
        _ => None,
    };
    for listener in &manifest.listeners {
        shared.door_for_demo(&manifest.id, listener, state.clone());
    }
    let opens = manifest.listeners.first().filter(|_| part == "-open");
    crate::ui::settings::plugins::doors::asks_for_demo(
        app,
        part == "-pace",
        match part {
            "-stopped" => Some(Stop::User),
            "-refused" => Some(Stop::Refused),
            _ => None,
        },
        opens.map(|listener| (manifest.id.clone(), listener.id.clone())),
    );
    if part == "-notice" {
        app.plugins.owe_notice_for_demo(&manifest.id);
    }
    shared.show_for_demo(manifest, package.translations);
}

/// A dialog with a list: the versions of an edited message.
fn versions(shared: &Shared) {
    let list = r#"{"type": "List@1", "empty": "", "items": [
        {"type": "Stack", "children": [
            {"type": "Text", "spans": [{"text": "Version 1 (first kept)", "strong": true}]},
            {"type": "Text", "small": true, "spans": [{"text": "The visit is on Thursday at three."}]},
            {"type": "Text", "small": true, "spans": [{"text": "Edited 11:38", "tone": "secondary"}]}
        ]},
        {"type": "Stack", "children": [
            {"type": "Text", "spans": [{"text": "Version 2", "strong": true}]},
            {"type": "Text", "small": true, "spans": [{"text": "The visit is on "},
                {"text": "Thursday", "tone": "danger", "background": "danger", "strike": true},
                {"text": "Friday", "tone": "success", "background": "success"}, {"text": " at three."}]},
            {"type": "Text", "small": true, "spans": [{"text": "Edited 11:39", "tone": "secondary"}]}
        ]},
        {"type": "Stack", "children": [
            {"type": "Text", "spans": [{"text": "Current version", "tone": "accent", "strong": true}]},
            {"type": "Text", "small": true, "spans": [{"text": "The visit is on Friday at "},
                {"text": "three", "tone": "danger", "background": "danger", "strike": true},
                {"text": "half past four", "tone": "success", "background": "success"}, {"text": "."}]}
        ]}
    ]}"#;
    match tree::parse_session(Anchor::Dialog, list, &|_| None) {
        Ok(tree::Drawing::Band(tree)) => shared.open_for_demo(Dialog {
            plugin: "example.voice-notes".into(),
            key: UiKey::Default(super::types::Star::Star),
            title: "Message versions".into(),
            tree,
        }),
        _ => log::error!("a demo's dialog is wrong"),
    }
}

/// Two sends that wait, one of which can only be edited or deleted, and one
/// that is being checked.
fn held(app: &App, shared: &Shared, chat: &str) {
    let finding = |level, text: &str, answer: Option<&str>| Finding {
        by: "example.voice-notes".into(),
        id: text.to_owned(),
        level,
        text: text.into(),
        answer: answer.map(Into::into),
        accepted_at: None,
    };
    let mut edit = Ticket::made_up(
        "1",
        chat,
        "The figures are wrong again. Who checked them?",
        vec![finding(Level::Stop, "It sounds angry", None)],
    );
    edit.editing = Some("m".into());
    let stopped = Ticket::made_up(
        "2",
        chat,
        "Did anybody read the notes I sent you last week about the engine?",
        vec![
            finding(Level::Warn, "It is a long sentence", None),
            finding(Level::Stop, "It sounds impatient", Some("Send anyway")),
        ],
    );
    let translated = r#"{"type": "Stack", "children": [
        {"type": "Text", "spans": [{"text": "Translation to German, not sent yet", "tone": "accent", "strong": true}]},
        {"type": "Text", "markup": "Hat jemand die Notizen gelesen?"},
        {"type": "Stack", "row": true, "children": [
            {"type": "Button", "label": "Send translation", "action": "a", "icon": "send"},
            {"type": "Button", "label": "Send original", "action": "b"}
        ]}
    ]}"#;
    match tree::parse(Anchor::TicketBand, translated) {
        Ok(drawing) => shared.tell(News::Set {
            plugin: "example.voice-notes".into(),
            anchor: Anchor::TicketBand,
            key: UiKey::Ticket(super::types::TicketRef {
                account: app.account().id.0.clone(),
                chat: chat.to_owned(),
                ticket: "2".into(),
            }),
            drawing: Some(drawing),
            keep: Keep::Session,
            content: None,
        }),
        Err(_) => log::error!("a demo's tree is wrong"),
    }
    let mut checking = Ticket::made_up("3", chat, "And thank you!", Vec::new());
    checking.state = State::Checking;
    shared.tell(News::Held {
        account: app.account().id.0.clone(),
        tickets: vec![edit, stopped, checking],
    });
}

fn question(manifest: &Manifest) -> Question {
    Question {
        number: 1,
        id: manifest.id.clone(),
        titles: Titles::new(&manifest.name, &manifest.description),
        version: Version::new(1, 2, 0),
        origin: Origin::Development(manifest.id.clone()),
        lines: Consent::of(manifest).lines(),
        sharing: Consent::of(manifest).sharing(),
        listed: false,
        signed: false,
        settings: Labels::plain(manifest),
        asks: Asks::First,
        from: None,
        scope: Scope::EveryAccount,
        locked_chats: Some(false),
        inherits: None,
        kept: None,
        brings: Vec::new(),
        has_waiting: false,
    }
}

/// The last voice message of the open chat.
fn voice(app: &App) -> Option<String> {
    let conversation = app.conversations.get(app.open_chat.as_ref()?)?;
    conversation
        .messages
        .iter()
        .rev()
        .find(|message| matches!(message.content, Content::Audio { .. }))
        .map(|message| message.id.clone())
}

/// The name of a plugin and the label of its row in a menu, each in English and
/// in Portuguese, the row's icon and check, and the rows inside it.
type Listed = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Option<bool>,
    &'static [(&'static str, &'static str)],
);

#[rustfmt::skip]
const MANY: [Listed; 40] = [
    ("Transcription", "Transcrição", "Transcribe new voice messages", "Transcrever novas mensagens de voz", "mic", Some(true), &[]),
    ("Translation", "Tradução", "Automatic translation", "Tradução automática", "languages", None, &[("My language: English", "Meu idioma: português"), ("The contact writes in English", "O contato escreve em inglês"), ("Turn off", "Desligar")]),
    ("Follow up", "Lembrete de resposta", "Waiting for an answer", "Esperando resposta", "clock", None, &[]),
    ("Promises", "Promessas", "Promises and reminders", "Promessas e lembretes", "bell", None, &[]),
    ("Snippets", "Textos prontos", "Snippets", "Textos prontos", "file-text", None, &[("Our address", "Nosso endereço"), ("Opening hours", "Horário de atendimento"), ("Find, add or edit…", "Buscar, adicionar ou editar…")]),
    ("Catch up", "Pôr em dia", "Summarize this chat", "Resumir esta conversa", "", None, &[]),
    ("Birthdays", "Aniversários", "Birthday…", "Aniversário…", "", None, &[]),
    ("Best hour", "Melhor hora", "Best time to write…", "Melhor hora para escrever…", "clock", None, &[]),
    ("Time zones", "Fuso horário", "Time zone of this contact…", "Fuso horário deste contato…", "", None, &[]),
    ("Chat status", "Status das conversas", "Chats by status", "Conversas por status", "", None, &[]),
    ("Custom fields", "Campos personalizados", "Custom fields…", "Campos personalizados…", "", None, &[]),
    ("Decisions", "Decisões", "Decisions", "Decisões", "", None, &[]),
    ("Group tasks", "Tarefas do grupo", "Tasks of the group", "Tarefas do grupo", "", None, &[]),
    ("File organizer", "Organizador de arquivos", "Saved files", "Arquivos salvos", "folder", None, &[]),
    ("Cloud folder", "Pasta na nuvem", "Saved files", "Arquivos salvos", "folder", None, &[]),
    ("Word alerts", "Alerta de palavras", "Messages with your words", "Mensagens com suas palavras", "", None, &[]),
    ("Reading list", "Ler depois", "Reading list", "Lista de leitura", "", None, &[]),
    ("Shopping list", "Lista de compras", "Shopping list", "Lista de compras", "", None, &[]),
    ("Countdown", "Contagem regressiva", "Start a countdown…", "Iniciar uma contagem regressiva…", "", None, &[]),
    ("Quiet send", "Envio silencioso", "Messages held for later", "Mensagens guardadas para depois", "", None, &[]),
    ("Scam shield", "Alerta de golpe", "Warn about signs of a scam", "Avisar sobre sinais de golpe", "", Some(true), &[]),
    ("Tone guard", "Guarda de tom", "Tone guard on", "Guarda de tom ativa", "", Some(false), &[]),
    ("Product catalog", "Catálogo de produtos", "Search the catalog", "Buscar no catálogo", "search", None, &[]),
    ("Call transcription", "Transcrição de chamadas", "Recorded calls", "Chamadas gravadas", "mic", None, &[]),
    ("Chat statistics", "Estatísticas das conversas", "Statistics", "Estatísticas", "", None, &[]),
    ("Typo fix", "Correção de digitação", "Fix typing mistakes", "Corrigir erros de digitação", "", Some(true), &[]),
    ("Language tutor", "Professor de idiomas", "My most frequent mistakes…", "Meus erros mais frequentes…", "", None, &[]),
    ("Service status", "Estado dos serviços", "Services of this chat", "Serviços desta conversa", "", None, &[]),
    ("Time to answer", "Prazo de resposta", "Waiting clients", "Clientes esperando", "", None, &[]),
    ("Unanswered questions", "Perguntas sem resposta", "Questions without an answer", "Perguntas sem resposta", "", None, &[]),
    ("Authorizations", "Autorizações", "Ask for an authorization…", "Pedir autorização…", "", None, &[]),
    ("Versions", "Versões", "How to ask for other versions of my text…", "Como pedir outras versões do meu texto…", "", None, &[]),
    ("External tools", "Ferramentas externas", "Allow tool mentions", "Permitir menções a ferramentas", "", Some(true), &[]),
    ("Chat notes", "Notas das conversas", "Notes of this chat", "Notas desta conversa", "pencil", None, &[]),
    ("Invoices", "Faturas", "Open invoices", "Faturas em aberto", "", None, &[]),
    ("Appointments", "Agenda", "Book an appointment…", "Marcar um horário…", "", None, &[]),
    ("Deliveries", "Entregas", "Where the delivery is", "Onde está a entrega", "", None, &[]),
    ("Contracts", "Contratos", "Contract of this client", "Contrato deste cliente", "file-text", None, &[]),
    ("Satisfaction", "Satisfação", "Ask how it went", "Perguntar como foi", "", None, &[]),
    ("Referrals", "Indicações", "Who referred this client", "Quem indicou este cliente", "", None, &[]),
];

/// The first `count` of them on, each with its row in both menus.
fn many(app: &App, shared: &Arc<Shared>, count: usize) {
    let pt = app.locale == Locale::PortugueseBrazil;
    for (at, (name, name_pt, label, label_pt, icon, checked, inside)) in
        MANY.iter().take(count).enumerate()
    {
        let said = |en: &'static str, other: &'static str| if pt { other } else { en };
        let id = format!("example.made-up-{at}");
        let text = NOTES
            .replace("example.voice-notes", &id)
            .replace("\"Voice notes\"", &format!("{:?}", said(name, name_pt)))
            .replace(
                "[[contributes.message-menu]]\nid = \"transcribe\"\nwhen = { kinds = [\"audio\"] }",
                "[[contributes.message-menu]]\nid = \"row\"\n\n[[contributes.chat-menu]]\nid = \"row\"",
            );
        let Ok(manifest) = manifest::parse(&text, Source::Development) else {
            log::error!("a demo's plugin is wrong: {name}");
            continue;
        };
        shared.show_for_demo(manifest, BTreeMap::new());
        let label = said(label, label_pt);
        let item = if inside.is_empty() {
            let mut item = json!({"label": label, "action": "row"});
            if let Some(checked) = checked {
                item["checked"] = (*checked).into();
            }
            item
        } else {
            let items = inside.iter().map(|(en, other)| said(en, other));
            let items: Vec<_> = items
                .map(|label| json!({"label": label, "action": "inside"}))
                .collect();
            json!({"label": label, "items": items})
        };
        let mut item = item;
        if !icon.is_empty() {
            item["icon"] = (*icon).into();
        }
        let menu = json!({"items": [item]}).to_string();
        for anchor in [Anchor::ChatMenu, Anchor::MessageMenu] {
            let Ok(drawing) = tree::parse(anchor, &menu) else {
                log::error!("a demo's menu is wrong: {menu}");
                continue;
            };
            shared.tell(News::Set {
                plugin: id.clone(),
                anchor,
                key: UiKey::Default(super::types::Star::Star),
                drawing: Some(drawing),
                keep: Keep::Stored,
                content: None,
            });
        }
    }
}

/// Gives the open chat's voice message a transcript, and the last message its
/// clicks.
fn draw(app: &App, shared: &Arc<Shared>) {
    let transcript = r#"{"type": "Stack", "children": [
        {"type": "Text", "spans": [{"text": "Transcription", "tone": "accent", "strong": true}]},
        {"type": "Text", "markup": "The engine weaves algebraic patterns. The notes are at https://example.com/notes"},
        {"type": "Button", "label": "Transcribe again", "action": "transcribe"}
    ]}"#;
    let clicks = r#"{"type": "Text", "spans": [{"text": "Clicks on this message: 3"}]}"#;
    let count = r#"{"items": [{"label": "Count a click", "action": "count"}]}"#;
    let again = r#"{"items": [{"label": "Transcribe again", "action": "transcribe", "icon": "refresh-cw"}]}"#;
    let Some(conversation) = app
        .open_chat
        .as_ref()
        .and_then(|chat| app.conversations.get(chat))
    else {
        return;
    };
    let set = |plugin: &str, anchor, id: Option<&str>, json| {
        let message = id.and_then(|id| conversation.message(id));
        let Ok(drawing) = tree::parse(anchor, json) else {
            log::error!("a demo's tree is wrong");
            return;
        };
        shared.tell(News::Set {
            plugin: plugin.to_owned(),
            anchor,
            key: message.map_or(UiKey::Default(super::types::Star::Star), |message| {
                UiKey::Message(MessageRef {
                    account: app.account().id.0.clone(),
                    chat: message.chat.clone(),
                    id: message.id.clone(),
                })
            }),
            drawing: Some(drawing),
            keep: Keep::Stored,
            content: message.map(|message| shown::print(&message.content)),
        });
    };
    set("parlo.sample", Anchor::MessageMenu, None, count);
    set("example.voice-notes", Anchor::MessageMenu, None, again);
    if let Some(voice) = voice(app) {
        set(
            "example.voice-notes",
            Anchor::MessageBand,
            Some(&voice),
            transcript,
        );
        set("parlo.sample", Anchor::MessageBand, Some(&voice), clicks);
    }
}
