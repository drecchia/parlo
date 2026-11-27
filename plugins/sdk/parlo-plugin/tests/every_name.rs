//! Compiles only: a plugin that uses every draft name once, as an author
//! would write it. A name that changes its shape stops here first. It is a
//! plugin from before phase 5, so it builds without that feature, unchanged.
#![cfg(not(feature = "phase-5"))]

use std::collections::BTreeMap;
use std::time::Duration;

use parlo_plugin::types::{
    Arg, ChatOptions, ChatRef, ChatRequest, Close, Content, Error, Event, Finding, Findings, Found,
    Hook, Keep, Label, Menu, MenuItem, MomentStyle, Needed, Node, Op, Open, Owner, Post,
    PostOptions, ReadLegacy, Ready, Reasoning, Record, RecordRef, Refresh, Resolve, Restore, Role,
    SendKind, SetSetting, SetTree, Severity, Star, TicketState, Toast, Tone, Tree, Turn, UiAction,
    UiKey, Verdict, When, code, draft,
};
use parlo_plugin::{
    Delivery, Level, Plugin, chats, has, info, legacy, llm, log, messages, outbox, sleep, store, ui,
};
use serde_json::json;

struct EveryName;
parlo_plugin::export!(EveryName);

const NAMES: [&str; 27] = [
    "host.info",
    "host.sleep",
    "store.set-setting",
    "llm.chat",
    "llm.request",
    "ui.toast",
    "ui.open",
    "ui.close",
    "ui.refresh",
    "messages.read",
    "chats.get",
    "outbox.status",
    "outbox.resolve",
    "outbox.restore",
    "legacy.read",
    "legacy.finish",
    "event:settings.changed@1",
    "anchor:ticket-band@1",
    "anchor:composer-band@1",
    "anchor:poll-band@1",
    "anchor:settings-band@1",
    "anchor:dialog@1",
    "component:Input@1",
    "component:Collapsible@1",
    "hook:transform@1",
    "hook:guard@1",
    // A name of the kernel, beside those that are drafts.
    "ui.set",
];

fn all(chat: &ChatRef) -> Node {
    Node::Stack {
        row: false,
        children: vec![
            Node::Input {
                name: "scenario".to_owned(),
                label: "Scenario".into(),
                value: String::new(),
                lines: Some(5),
                max: Some(4000),
                placeholder: Some(Label::verbatim("Formal")),
                submit: Some("save".to_owned()),
            },
            Node::Button {
                label: "Save".into(),
                action: "save".to_owned(),
                tone: Tone::Accent,
                tip: Some("Compiles it".into()),
                icon: Some("check".to_owned()),
                if_changed: true,
                menu_only: false,
            },
            Node::Collapsible {
                label: Label::with(
                    "Compiled {when}: {why}",
                    [
                        (
                            "when",
                            Arg::Moment {
                                at: 0,
                                style: MomentStyle::Moment,
                            },
                        ),
                        (
                            "why",
                            Label::with("{chat}", [("chat", chat.chat.as_str().into())]).into(),
                        ),
                    ],
                ),
                children: vec![Node::Text {
                    spans: Vec::new(),
                    markup: Some("*oi*".to_owned()),
                    tip: Some("Again".into()),
                    icon: Some("shield".to_owned()),
                }],
            },
        ],
    }
}

fn menu() -> Menu {
    let english = MenuItem::Action {
        label: Label::verbatim("English"),
        action: "to:English".to_owned(),
        icon: None,
        when: Some(When {
            has_text: Some(true),
            ..When::default()
        }),
        checked: Some(true),
    };
    let other = MenuItem::Input {
        input: "language".to_owned(),
        label: "Other language…".into(),
        action: "to".to_owned(),
    };
    let heading = MenuItem::Heading {
        heading: "The contact writes in".into(),
    };
    Menu {
        items: vec![MenuItem::Submenu {
            label: "Translate".into(),
            items: vec![heading, english, other],
            icon: None,
            when: None,
        }],
    }
}

async fn set(anchor: &str, key: UiKey, tree: Tree) -> Result<(), Error> {
    ui::set(&SetTree {
        anchor: anchor.to_owned(),
        key,
        tree: Some(tree),
        keep: Keep::Session,
    })
    .await
}

impl Plugin for EveryName {
    async fn ready(_: Delivery, _: Ready) -> Result<(), Error> {
        let mut at = ReadLegacy {
            item: "scenario".to_owned(),
            ..ReadLegacy::default()
        };
        loop {
            let page = legacy::read(&at).await?;
            for row in page.rows {
                log(Level::Debug, if row.is_null() { "empty" } else { "row" });
            }
            at.cursor = page.cursor;
            if at.cursor.is_none() {
                return legacy::finish(false).await;
            }
        }
    }

    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        match event {
            Event::MessageStored(stored) => {
                let (_, _) = (
                    stored.original,
                    stored.accepted.first().map(|one| (&one.id, one.at)),
                );
                matches!(stored.content, Content::Interactive { .. });
            }
            Event::SettingsChanged(changed) => {
                ui::refresh(&Refresh {
                    anchor: "message-band".to_owned(),
                    chat: changed.chat,
                })
                .await?;
                assert_eq!(
                    (changed.key, changed.value),
                    ("mode".to_owned(), json!("block"))
                );
            }
            Event::Unsupported => {}
        }
        Ok(())
    }

    async fn ui_needed(_: Delivery, needed: Needed) -> Result<(), Error> {
        let UiKey::Ticket(at) = needed.key else {
            return set(
                &needed.anchor,
                UiKey::Default(Star::Star),
                Tree::Menu(menu()),
            )
            .await;
        };
        let ticket = outbox::status(&at.ticket).await?;
        let waits = ticket.state == TicketState::Parked && ticket.holder.is_some();
        assert!(waits, "{} {:?}", ticket.text, ticket.mentions);
        set(
            &needed.anchor,
            UiKey::Ticket(at),
            Tree::Band(all(&ticket.chat)),
        )
        .await
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        let cause = delivery.id;
        match action.key {
            UiKey::Ticket(at) if action.action == "send" => {
                let mut answer = Resolve {
                    ticket: at.ticket,
                    text: Some("oi".to_owned()),
                    mentions: None,
                    cause,
                };
                answer.text = action.values.get("text").cloned();
                outbox::resolve(&answer).await
            }
            UiKey::Ticket(at) => {
                let restored = outbox::restore(&Restore {
                    ticket: at.ticket,
                    text: None,
                    mentions: None,
                    cause,
                })
                .await;
                match restored {
                    Err(error) if [code::BUSY, code::NOT_OPEN].contains(&error.code.as_str()) => {
                        ui::toast(&Toast {
                            text: "Empty the message box first".into(),
                            tone: Tone::Warning,
                        })
                        .await
                    }
                    other => other,
                }
            }
            UiKey::Message(message) => {
                for found in messages::read(vec![message]).await? {
                    match found {
                        Found::Message(read) => assert!(!read.from_me, "{:?}", read.content),
                        Found::Error(error) => return Err(error),
                    }
                }
                Ok(())
            }
            UiKey::Chat(chat) => {
                let known = chats::get(&chat).await?;
                store::set_setting(&SetSetting {
                    key: "auto".to_owned(),
                    chat: Some(chat.clone()),
                    value: json!(true),
                    cause: Some(cause.clone()),
                })
                .await?;
                ui::open(&Open {
                    anchor: draft::DIALOG.to_owned(),
                    key: UiKey::Chat(chat.clone()),
                    title: Label::verbatim(known.name),
                    tree: all(&chat),
                    cause: Some(cause),
                })
                .await?;
                ui::close(&Close {
                    anchor: draft::DIALOG.to_owned(),
                    key: UiKey::Chat(chat),
                })
                .await
            }
            UiKey::Default(Star::Star) => {
                sleep(Duration::from_secs(30)).await?;
                Err(Error::new(code::CANCELLED, info().await?.locale))
            }
        }
    }

    async fn transform(delivery: Delivery, hook: Hook) -> Result<Verdict, Error> {
        if hook.kind == SendKind::Media || delivery.attempt > 0 {
            return Ok(Verdict::Stop { reason: None });
        }
        let record = Record {
            at: RecordRef {
                account: None,
                owner: Owner::Ticket(hook.at()),
                key: "outgoing".to_owned(),
            },
            value: json!(hook.text),
        };
        store::batch(vec![Op::Put(record)]).await?;
        let asked = llm::chat(&ChatRequest {
            provider: "p".to_owned(),
            model: "m".to_owned(),
            messages: vec![
                Turn {
                    role: Role::System,
                    content: "Translate".to_owned(),
                },
                Turn {
                    role: Role::User,
                    content: hook.text,
                },
            ],
            options: ChatOptions {
                max_tokens: Some(32),
                temperature: Some(0.0),
                timeout_ms: Some(10_000),
                reasoning: Some(Reasoning::None),
            },
        })
        .await?;
        Ok(if asked.tokens == 0 {
            Verdict::Park {
                reason: "Not sent yet".into(),
            }
        } else {
            Verdict::Continue {
                text: Some(asked.text),
                mentions: Some(hook.mentions),
            }
        })
    }

    async fn guard(_: Delivery, hook: Hook) -> Result<Findings, Error> {
        if !hook.accepted.is_empty() {
            return Ok(Findings::default());
        }
        let answer = llm::request(&Post {
            provider: "p".to_owned(),
            path: "/api/alpha/decisions".to_owned(),
            body: json!({"state": hook.text}),
            options: PostOptions {
                timeout_ms: Some(20_000),
            },
        })
        .await?;
        let levels = [Severity::Stop, Severity::Unchecked, Severity::Warn];
        let finding = |level| Finding {
            id: answer.body.clone(),
            level,
            text: "Blocked".into(),
            answer: Some("Send anyway".into()),
        };
        Ok(Findings {
            findings: levels.map(finding).into(),
        })
    }
}

/// Calls Parlo, so it only has to compile here.
#[allow(dead_code, reason = "there is no Parlo behind a test")]
fn asks_for_every_name() -> BTreeMap<&'static str, bool> {
    NAMES.map(|name| (name, has(name))).into()
}

#[test]
fn the_drafts_are_asked_for_under_their_own_names() {
    for (kind, literal) in [
        ("event", draft::SETTINGS_CHANGED),
        ("anchor", draft::TICKET_BAND),
        ("anchor", draft::COMPOSER_BAND),
        ("anchor", draft::POLL_BAND),
        ("anchor", draft::SETTINGS_BAND),
        ("anchor", draft::DIALOG),
        ("component", draft::INPUT),
        ("component", draft::COLLAPSIBLE),
        ("hook", draft::TRANSFORM),
        ("hook", draft::GUARD),
    ] {
        assert!(NAMES.contains(&format!("{kind}:{literal}").as_str()));
    }
}
