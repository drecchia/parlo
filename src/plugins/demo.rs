//! Pages of `--demo-page` for plugins: made-up ones, drawn as real ones are,
//! with no package, no thread and no file behind them.

use std::sync::Arc;

use semver::Version;

use super::authorize::Scope;
use super::consent::{Consent, Sharing};
use super::host::files::{Listing, Question, Row};
use super::host::updates::{Followed, Waiting};
use super::host::{Dialog, News, Shared, shown};
use super::install::bundled::Offer;
use super::install::registry::Origin;
use super::install::{Asks, Why};
use super::manifest::{self, Manifest, Source};
use super::outbox::{Finding, Level, State, Ticket};
use super::source::Place;
use super::types::{Keep, MessageRef, UiKey};
use super::ui::{Anchor, tree};
use crate::app::App;
use crate::i18n::Locale;
use crate::llm_providers;
use crate::llm_providers::keys::{self, Status};
use crate::model::{Action, Content, Page};
use crate::plugins::text::{Labels, Titles, fork_tr};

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

/// Shows `part`: `plugins-page`, `plugins-ask`, `plugins-ask-github`, `plugins-chat`,
/// `plugins-menu`, `plugins-held`, `plugins-dialog` or `plugins-info`, in the dark
/// theme with `-dark` after it and in Portuguese with `-pt` after that.
pub fn demo(app: &mut App, part: &str) {
    let part = match part.strip_suffix("-pt") {
        Some(rest) => {
            app.locale = Locale::PortugueseBrazil;
            rest
        }
        None => part,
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
    match part {
        "plugins-page" | "plugins-ask" | "plugins-ask-github" => {
            app.page = Page::Settings;
            app.settings_search = fork_tr(app.locale, "Plugins").into_owned();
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
                titles: Titles::new(&manifest.name, &manifest.description),
                version: manifest.version.clone(),
                origin,
                waiting: None,
                followed: None,
                off,
                scope: Scope::EveryAccount,
                locked_chats: false,
                checks: Vec::new(),
                sharing: Consent::of(manifest).sharing(),
            };
            let offer = |id: &str, name: &str, description: &str| Offer {
                id: id.into(),
                titles: Titles::new(name, description),
                version: Version::new(1, 0, 0),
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
                titles: Titles::new("My plugin", ""),
                off: Some(Why::Disabled),
                origin: development,
                ..counter.clone()
            };
            mine.waiting = None;
            let tools = Row {
                id: "parlo.external-tools".into(),
                titles: Titles::new("External tools", ""),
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
            shared.show_for_demo(notes);
        }
        _ => {
            shared.show_for_demo(counter);
            shared.show_for_demo(notes);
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
        signed: false,
        settings: Labels::plain(manifest),
        asks: Asks::First,
        from: None,
        scope: Scope::EveryAccount,
        locked_chats: false,
        inherits: None,
        kept: None,
        brings: Vec::new(),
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
