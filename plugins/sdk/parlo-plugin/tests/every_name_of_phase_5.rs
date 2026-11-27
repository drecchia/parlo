//! Compiles only: a plugin that uses every draft name of phase 5 once, as an
//! author would write it. `every_name.rs` is the one written before them, and
//! still has to build without the feature.

use std::collections::BTreeMap;

use parlo_plugin::types::{
    Accepts, Address, Align, Argument, Badge, Body, CancelledBy, ChatRef, Choices, Claim,
    CompareAndSet, Content, CopyText, Destination, Destinations, EnsureLocal, Error, Event,
    Existing, Fetch, Files, FormField, ForwardConfirmed, Found, GiveFile, Hook, How, IfParked,
    Interception, Item, ItemRef, Keep, Label, MentionItem, Mentions, Node, Op, Owner, PartContent,
    PartState, Prompt, Query, Ready, Record, RecordRef, RestoreText, Run, Schedule, ScheduleDue,
    Secret, SecretState, SendRequest, SendStatus, SetTree, SettingRef, SharedTranscript, Source,
    Span, Star, TicketState, Toast, Tone, Tree, UiAction, UiKey, When, code, draft, draft::option,
};
use parlo_plugin::{
    Delivery, Plugin, chats, composer, has, http, info, media, messages, outbox, process, schedule,
    store, ui,
};
use serde::Deserialize;
use serde_json::json;

struct EveryName;
parlo_plugin::export!(EveryName);

const NAMES: [&str; 42] = [
    "chats.accounts",
    "schedule.set",
    "outbox.send",
    "outbox.withdraw",
    "composer.compare-and-set",
    "http.fetch",
    "process.run",
    "process.file",
    "ui.copy",
    "event:app.started@1",
    "event:account.changed@1",
    "event:message.edited@1",
    "event:message.revoked@1",
    "event:ticket.changed@1",
    "hook:intercept@1",
    "anchor:forward.destination@1",
    "anchor:composer.mention@1",
    "anchor:timeline-band@1",
    "anchor:chat-badge@1",
    "component:MessagePreview@1",
    "component:List@1",
    "option:host.info.version@1",
    "option:messages.read.copy@1",
    "option:messages.read.details@1",
    "option:media.ensure-local.mime@1",
    "option:store.batch.if-absent@1",
    "option:store.batch.blobs@1",
    "option:store.batch.share@1",
    "option:Text.small@1",
    "option:Stack.align@1",
    "option:ui.toast.chat@1",
    "option:when.mention@1",
    "option:settings.shown-when@1",
    "option:settings.list@1",
    "option:settings.secret@1",
    "option:settings.choices@1",
    // Older ones that the plugin below also calls.
    "host.info",
    "messages.read",
    "media.ensure-local",
    "outbox.status",
    "ui.toast",
    "ui.set",
];

#[derive(Deserialize)]
struct Tool {
    name: String,
    url: Secret,
}

async fn set(anchor: &str, key: UiKey, tree: Tree, at: Option<i64>) -> Result<(), Error> {
    ui::set(&SetTree {
        anchor: anchor.to_owned(),
        key,
        tree: Some(tree),
        keep: Keep::Stored,
        at,
    })
    .await
}

fn tools() -> SettingRef {
    SettingRef {
        key: "tools".to_owned(),
        chat: None,
    }
}

/// The dialog's rows and the names that can be mentioned.
async fn offer() -> Result<(), Error> {
    let tools: Vec<Item<Tool>> = store::setting(&tools()).await?.unwrap_or_default();
    let mut rows = Vec::new();
    let mut items = Vec::new();
    for Item { id, fields } in tools {
        if fields.url.secret != SecretState::Set {
            continue;
        }
        rows.push(Destination {
            id: id.clone(),
            section: Some("Tools".into()),
            label: Some(Label::verbatim(&fields.name)),
            note: Some("Webhook".into()),
            icon: Some("webhook".to_owned()),
            prompt: Some(Prompt {
                label: "Prompt (optional)".into(),
                max: 4000,
            }),
            accepts: Some(Accepts {
                max_bytes: Some(64 << 20),
                ..Accepts::default()
            }),
            otherwise: Some("Too large".into()),
            ..Destination::default()
        });
        items.push(MentionItem {
            id,
            name: fields.name,
            contacts: true,
        });
    }
    for account in chats::accounts().await? {
        rows.push(Destination {
            id: format!("account:{}", account.account),
            account: Some(account.account),
            accepts: Some(Accepts {
                kinds: Some(vec!["text".to_owned()]),
                view_once: Some(false),
                max_bytes: None,
            }),
            otherwise: Some(Label::with("Can't be sent: {kinds}", [])),
            ..Destination::default()
        });
    }
    let every = || UiKey::Default(Star::Star);
    let rows = Tree::Destinations(Destinations { rows });
    set(draft::FORWARD_DESTINATION, every(), rows, None).await?;
    let mentions = Tree::Mentions(Mentions {
        trigger: "@".to_owned(),
        section: "Tools".into(),
        note: "Asks in private".into(),
        items,
        line: Label::with("→ @{name}", []),
    });
    set(draft::COMPOSER_MENTION, every(), mentions, None).await
}

/// A kept version, a difference and an answer, for a dialog or a band.
fn drawn(previous: Content, blobs: Files) -> Node {
    let gone = Span {
        text: Label::verbatim("before"),
        tone: Tone::Danger,
        strong: false,
        background: Some(Tone::Danger),
        strike: true,
    };
    let text = Node::Text {
        spans: vec![gone],
        markup: None,
        tip: None,
        icon: None,
        small: true,
    };
    let preview = Node::MessagePreview {
        content: previous,
        blobs,
        caption: true,
    };
    Node::Stack {
        row: false,
        align: Some(Align::End),
        children: vec![Node::List {
            items: vec![preview, text],
            empty: "Nothing kept".into(),
        }],
    }
}

/// What a transcript another plugin made says of a message.
async fn transcript(message: &Owner) -> Result<Option<String>, Error> {
    let shared = store::shared(&Query {
        shared: Some("parlo.transcript".to_owned()),
        owner: Some(message.clone()),
        ..Query::default()
    })
    .await?;
    let read = shared.records.into_iter().find(|one| {
        let source: Option<&Source> = one.record.source.as_ref();
        one.active && one.record.state != Some(Claim::Doubt) && source.is_none()
    });
    Ok(read
        .and_then(|one| serde_json::from_value::<SharedTranscript>(one.record.value).ok())
        .map(|words| words.text))
}

impl Plugin for EveryName {
    async fn ready(_: Delivery, _: Ready) -> Result<(), Error> {
        let about = info().await?;
        let writes = about.env.contains_key("ZAPFAST_MCP_ALLOW_WRITE");
        assert!(
            !writes,
            "{} {} {}",
            about.version, about.os, about.time_zone
        );
        schedule::set(&Schedule {
            key: "expiry".to_owned(),
            account: None,
            at: Some(0),
        })
        .await?;
        offer().await
    }

    async fn schedule_due(_: Delivery, due: ScheduleDue) -> Result<(), Error> {
        schedule::set(&Schedule {
            key: due.key,
            account: due.account,
            at: Some(due.at + 86_400_000),
        })
        .await
    }

    async fn event(delivery: Delivery, event: Event) -> Result<(), Error> {
        match event {
            Event::MessageStored(stored) if stored.unread && !stored.details.edited => {
                let chat = ChatRef {
                    account: stored.message.account,
                    chat: stored.message.chat,
                };
                let allowed: Option<Choices> = store::setting(&SettingRef {
                    key: "allowed".to_owned(),
                    chat: Some(chat.clone()),
                })
                .await?;
                if allowed.is_none_or(|ticked| ticked.is_empty()) {
                    return Ok(());
                }
                let answer = PartContent::Text {
                    text: "At ten.".to_owned(),
                };
                let mut send = SendRequest::new(chat, "auto/m/1", vec![answer.into()]);
                send.reply_to = Some(stored.message.id);
                send.if_parked = IfParked::Fail;
                send.retry = true;
                send.band = Some(Node::markup("Sent automatically"));
                match outbox::send(&send).await {
                    Err(error) if error.code == code::QUOTE_GONE => Ok(()),
                    other => other.map(drop),
                }
            }
            Event::MessageRevoked(gone) => {
                let at = RecordRef::new(Owner::Message(gone.message.clone()), "v/1");
                let mut record = Record::new(at.clone(), json!(gone.previous));
                record.if_absent = true;
                record.blobs = gone.blobs.into();
                match store::batch(vec![Op::Put(record.clone())]).await {
                    Err(error) if Existing::of(&error).is_some() => {}
                    Err(error) if error.code == code::FULL => {
                        record.blobs = BTreeMap::new();
                        store::batch(vec![Op::Put(record)]).await?;
                    }
                    other => other?,
                }
                let kept = store::record(&at).await?.map(|record| record.blobs);
                let files = kept.map_or_else(Files::default, |blobs| Files {
                    file: blobs.get("file").cloned(),
                    thumbnail: blobs.get("thumbnail").cloned(),
                });
                set(
                    "message-band",
                    UiKey::Message(gone.message),
                    Tree::Band(drawn(gone.previous, files)),
                    None,
                )
                .await
            }
            Event::MessageEdited(edited) => {
                assert_ne!(edited.previous, edited.current, "{}", edited.seq);
                Ok(())
            }
            Event::TicketChanged(changed) => {
                let ended = changed.ticket.state == TicketState::Ended;
                let by_user = changed.ticket.parts.iter().any(|part| {
                    part.state == PartState::Cancelled && part.by == Some(CancelledBy::User)
                });
                if !ended || by_user {
                    return Ok(());
                }
                ui::toast(&Toast {
                    text: "Sent".into(),
                    tone: Tone::Success,
                    chat: Some(changed.ticket.chat),
                })
                .await
            }
            Event::AppStarted(started) => {
                let mut asked = SendStatus::of_token(started.account, "auto/m/1");
                asked.wait_ms = Some(20_000);
                let ticket = outbox::sent(&asked).await?;
                let by_ticket = SendStatus::of_ticket(ticket.chat.account, ticket.ticket);
                assert!(outbox::withdraw(&by_ticket).await?.withdrawn);
                Ok(())
            }
            Event::AccountChanged(_) => offer().await,
            Event::SettingsChanged(changed) if changed.item.is_some() => offer().await,
            _ => {
                assert!(delivery.attempt == 0);
                Ok(())
            }
        }
    }

    async fn intercept(delivery: Delivery, hook: Hook) -> Result<Interception, Error> {
        let Some(question) = hook.text.strip_prefix("@CRM ") else {
            return Ok(Interception::Stop {
                restore: RestoreText::Original,
                reason: Some("Say what to ask".into()),
            });
        };
        let key = UiKey::Item(ItemRef {
            account: hook.chat.account.clone(),
            chat: hook.chat.chat.clone(),
            item: delivery.id,
        });
        let row = Tree::Band(Node::markup(question));
        set(draft::TIMELINE_BAND, key, row, Some(1_795_000_000_000)).await?;
        let badge = Tree::Badge(Badge {
            icon: "bot".to_owned(),
            tip: "May ask tools".into(),
        });
        set(draft::CHAT_BADGE, UiKey::Chat(hook.chat), badge, None).await?;
        Ok(Interception::Stop {
            restore: RestoreText::None,
            reason: None,
        })
    }

    async fn forward_confirmed(delivery: Delivery, forward: ForwardConfirmed) -> Result<(), Error> {
        let asked = forward
            .messages
            .iter()
            .map(|id| parlo_plugin::types::MessageRef {
                account: forward.from.account.clone(),
                chat: forward.from.chat.clone(),
                id: id.clone(),
            });
        let mut lines = Vec::new();
        for found in messages::read_to_copy(asked.collect()).await? {
            let Found::Message(message) = found else {
                continue;
            };
            let here = message.message;
            let said = transcript(&Owner::Message(here.clone())).await?;
            let file = media::ensure_local(&EnsureLocal {
                message: here,
                manual: true,
            })
            .await?;
            assert!(file.mime.is_some() && file.size > Some(0) && file.extension.is_some());
            lines.extend(message.copy.map(|copied| copied.line()));
            lines.extend(said);
        }
        let cause = Some(delivery.id);
        let path = process::file(&GiveFile {
            blob: "b_4".to_owned(),
            name: "1.jpg".to_owned(),
        })
        .await?;
        let ran = process::run(&Run {
            command: "orca".to_owned(),
            args: vec!["send".into(), Argument::File { file: path }],
            timeout_ms: Some(30_000),
            max_output: Some(1 << 20),
            cause: cause.clone(),
        })
        .await?;
        assert_eq!(ran.exit, Some(0));
        let fetched = http::fetch(&Fetch {
            url: Address {
                setting: "tools".to_owned(),
                item: Some(forward.row),
                field: Some("url".to_owned()),
            },
            method: "POST".to_owned(),
            headers: BTreeMap::new(),
            body: Some(Body::Form {
                form: vec![FormField::Text {
                    name: "text".to_owned(),
                    text: lines.join("\n"),
                    mime: None,
                }],
            }),
            timeout_ms: Some(300_000),
            max_bytes: Some(65_537),
            cause,
        })
        .await?;
        composer::compare_and_set(&CompareAndSet {
            chat: forward.from,
            text: fetched.body,
            expect: vec![String::new()],
            how: None,
            cause: None,
        })
        .await
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        let UiKey::Item(item) = action.key else {
            return Ok(());
        };
        ui::copy(&CopyText {
            text: "At ten.".to_owned(),
            cause: delivery.id.clone(),
        })
        .await?;
        composer::compare_and_set(&CompareAndSet {
            chat: ChatRef {
                account: item.account,
                chat: item.chat,
            },
            text: "At ten.".to_owned(),
            expect: Vec::new(),
            how: Some(How::Append),
            cause: Some(delivery.id),
        })
        .await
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
        ("event:", draft::APP_STARTED),
        ("event:", draft::ACCOUNT_CHANGED),
        ("event:", draft::MESSAGE_EDITED),
        ("event:", draft::MESSAGE_REVOKED),
        ("event:", draft::TICKET_CHANGED),
        ("hook:", draft::INTERCEPT),
        ("anchor:", draft::FORWARD_DESTINATION),
        ("anchor:", draft::COMPOSER_MENTION),
        ("anchor:", draft::TIMELINE_BAND),
        ("anchor:", draft::CHAT_BADGE),
        ("component:", draft::MESSAGE_PREVIEW),
        ("component:", draft::LIST),
        ("option:settings.", draft::LIST_SETTING),
        ("option:settings.", draft::SECRET),
        ("option:settings.", draft::CHOICES),
        ("", option::HOST_INFO),
        ("", option::MESSAGE),
        ("", option::COPY),
        ("", option::LOCAL),
        ("", option::IF_ABSENT),
        ("", option::BLOBS),
        ("", option::SHARE),
        ("", option::TEXT),
        ("", option::ALIGN),
        ("", option::TOAST_CHAT),
        ("", option::MENTION),
        ("", option::SHOWN_WHEN),
    ] {
        let name = format!("{kind}{literal}");
        assert!(NAMES.contains(&name.as_str()), "{name}");
    }
}

#[test]
fn a_condition_can_ask_for_a_mention() {
    let when: When = serde_json::from_value(json!({"mention": true})).unwrap();
    assert_eq!(when.mention, Some(true));
}
