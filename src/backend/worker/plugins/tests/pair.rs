//! The two plugins that act on what the user sends, with their real packages
//! and a provider on this computer.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicUsize;
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};

use super::pilot::is_whole;
use super::*;
use crate::llm_providers::{Kind, Provider};
use crate::model::Page;
use crate::plugins::types::ItemRef;

pub(super) const TRANSLATION: &str = "parlo.translation";
pub(super) const TRANSLATION_PACKAGE: &[u8] =
    include_bytes!("../../../../../tests/fixtures/plugins/parlo.translation-0.0.1.parlo-plugin");
pub(super) const TONE: &str = "parlo.tone-guard";
pub(super) const TONE_PACKAGE: &[u8] =
    include_bytes!("../../../../../tests/fixtures/plugins/parlo.tone-guard-0.0.1.parlo-plugin");

/// What the preparation model makes of a scenario.
const QUESTIONS: &str = r#"{"questions": {"complies": {"type": "noul",
    "instructions": "Does it respect the scenario?",
    "criteria": {"true": "Formal and friendly", "false": "Rude"}}},
  "pass": {"complies": true}}"#;

/// The line above the message box before there is a scenario.
pub(super) const INACTIVE: &str = "Not compiled: the guard is inactive until you save a scenario.";

/// What the provider was asked: the path and the body.
pub(super) type Asked = Arc<Mutex<Vec<(String, Value)>>>;

/// Answers as the models of both plugins would: "ruim" is rude, and a
/// translation is the text in capitals.
fn answer(path: &str, body: &Value) -> Value {
    if path == "/api/alpha/decisions" {
        let text = body["state"]["message"].as_str().unwrap().to_lowercase();
        let complies = if text.contains("ruim") { 0.03 } else { 0.95 };
        return json!({
            "id": "one", "model": body["model"],
            "answers": {"complies": {"type": "noul", "noul": complies, "confidence": 0.9}},
        });
    }
    assert_eq!(path, "/v1/chat/completions");
    let text = match body["model"].as_str().unwrap() {
        "classifier" => "TRANSLATE".to_owned(),
        "preparer" => QUESTIONS.to_owned(),
        "translator" => {
            let turns = body["messages"].as_array().unwrap();
            let user = turns.last().unwrap()["content"].as_str().unwrap();
            let user = user.replace("<text>", "").replace("</text>", "");
            user.trim().to_uppercase()
        }
        other => panic!("{other} was not chosen"),
    };
    json!({
        "choices": [{"message": {"content": text}}],
        "usage": {"total_tokens": 7},
    })
}

pub(super) fn provider() -> (Provider, Asked) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let asked = Asked::default();
    let heard = Arc::clone(&asked);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut part = [0; 4096];
            while !is_whole(&request) {
                let read = stream.read(&mut part).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&part[..read]);
            }
            let text = String::from_utf8_lossy(&request);
            let (head, body) = text.split_once("\r\n\r\n").unwrap();
            let path = head.split_whitespace().nth(1).unwrap().to_owned();
            let body: Value = serde_json::from_str(body).unwrap();
            let answer = answer(&path, &body).to_string();
            heard
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((path, body));
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            )
            .unwrap();
        }
    });
    let provider = Provider {
        name: "On this computer".into(),
        kind: Kind::Local,
        endpoint,
        ..Provider::default()
    };
    (provider, asked)
}

impl Stage {
    /// As the user changes a setting on the page, or in the chat's panel.
    pub(super) async fn choose(&mut self, plugin: &'static str, key: &'static str, value: Value) {
        let saved = value.clone();
        self.shared
            .files()
            .run(move |files| files.set_setting(plugin, key, saved));
        self.until("the setting", |stage| {
            let live = stage.shared.live(plugin).unwrap();
            stage
                .shared
                .with_saved(&live, None, |saved| saved(key).app == Some(&value))
        })
        .await;
        self.shared
            .setting_changed(plugin.to_owned(), key.to_owned(), None, None);
    }

    async fn choose_here(&mut self, plugin: &str, key: &str, value: Value) {
        let op = Op::SetSetting {
            plugin: plugin.into(),
            key: key.into(),
            chat: PEER.into(),
            value,
            reply: None,
        };
        self.worker
            .handle_command(Command::Plugin(Box::new(op)))
            .await;
        let chat = ChatRef {
            account: self.app.accounts[0].id.0.clone(),
            chat: PEER.into(),
        };
        self.shared
            .setting_changed(plugin.to_owned(), key.to_owned(), Some(chat), None);
    }

    /// Both, on, with the models of [`answer`].
    async fn translation(&mut self, provider: &str, preview: bool) {
        self.install_from(TRANSLATION_PACKAGE, TRANSLATION).await;
        for (key, value) in [
            ("enabled", json!(true)),
            ("provider", json!(provider)),
            ("classifier-model", json!("classifier")),
            ("model", json!("translator")),
            ("my-language", json!("Portuguese")),
            ("preview", json!(preview)),
        ] {
            self.choose(TRANSLATION, key, value).await;
        }
        self.choose_here(TRANSLATION, "contact-language", json!("English"))
            .await;
        self.choose_here(TRANSLATION, "auto", json!(true)).await;
    }

    /// A plugin with a row between the messages and a mark beside the name.
    pub(super) async fn places(&mut self) {
        const ID: &str = "example.places";
        let manifest = format!(
            r#"
manifest = 1
id = "{ID}"
name = "Places"
version = "1.0.0"
description = "Draws a row and a mark"
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[contributes."timeline-band@1"]]
id = "row"

[[contributes."chat-badge@1"]]
id = "mark"
"#
        );
        let wasm = wat::parse_str(include_str!("guard.wat")).unwrap();
        self.install_from(&packed(&manifest, &wasm), ID).await;
        self.until("its code", |stage| {
            stage.shared.engine().status(ID).is_some()
        })
        .await;
        // One frame tells the worker of it, and the worker hears it in the next.
        for _ in 0..2 {
            self.turn(Vec::new()).await;
        }
        let account = self.app.accounts[0].id.0.clone();
        let row = json!({"type": "Stack", "children": [
            {"type": "Text", "spans": [{"text": "A row of its own"}]},
            {"type": "Button", "action": "delete", "label": "Delete the row"},
        ]});
        let mark = json!({"icon": "bot", "tip": "Its people may ask"});
        for (anchor, key, json) in [
            (
                Anchor::TimelineBand,
                UiKey::Item(ItemRef {
                    account: account.clone(),
                    chat: PEER.into(),
                    item: "one".into(),
                }),
                row,
            ),
            (
                Anchor::ChatBadge,
                UiKey::Chat(ChatRef {
                    account,
                    chat: PEER.into(),
                }),
                mark,
            ),
        ] {
            let json = json.to_string();
            let drawing = tree::parse(anchor, &json).unwrap();
            let drawing = match anchor {
                Anchor::TimelineBand => drawing.at((FIRST + 60) * 1000, false),
                _ => drawing,
            };
            self.set_tree(SetTree {
                live: self.shared.live(ID).unwrap(),
                anchor,
                key,
                tree: Some((json, drawing)),
                keep: Keep::Session,
                began: None,
            })
            .await
            .unwrap();
        }
        self.until("the mark", |stage| {
            stage.app.plugins.draws_at(Anchor::ChatBadge)
        })
        .await;
    }

    async fn tone_guard(&mut self, provider: &str) {
        self.install_from(TONE_PACKAGE, TONE).await;
        for (key, value) in [
            ("enabled", json!(true)),
            ("provider", json!(provider)),
            ("classifier-model", json!("judge")),
            ("preparation-model", json!("preparer")),
            ("allow-send-anyway", json!(true)),
        ] {
            self.choose(TONE, key, value).await;
        }
    }

    /// Scrolls the page down until this text is where it can be clicked, and up
    /// again when it only came once the page was past it.
    pub(super) async fn see_in_view(&mut self, text: &str) -> Rect {
        for turn in 0..2000 {
            let down = turn / 200 % 2 == 0;
            let output = self
                .turn(vec![
                    Input::PointerMoved(egui::pos2(800.0, 500.0)),
                    Input::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, if down { -40.0 } else { 40.0 }),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Unknown,
                        modifiers: egui::Modifiers::NONE,
                    },
                ])
                .await;
            let there = found(&output, &|painted| painted == text);
            if there.is_some_and(|rect| (100.0..880.0).contains(&rect.center().y)) {
                // What was turned goes on for a moment, on Linux by a glide of
                // its own, and may take the text out of sight: look again then.
                self.sees(text).await;
                let output = self.turn(Vec::new()).await;
                let there = found(&output, &|painted| painted == text);
                if let Some(rect) = there
                    && (100.0..880.0).contains(&rect.center().y)
                {
                    return rect;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let output = self.turn(Vec::new()).await;
        panic!("{text:?} is nowhere on the page: {:?}", painted(&output));
    }

    async fn until_heard(&mut self, asked: &Asked, path: &str) {
        self.until(path, |_| {
            let asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
            asked.iter().any(|(known, _)| known == path)
        })
        .await;
    }
}

#[tokio::test]
async fn what_is_written_is_translated_shown_and_sent_on_a_click() {
    let (provider, _) = provider();
    let id = provider.id.as_str().to_owned();
    let mut stage = Stage::new();
    stage.connect().await;
    stage.app.settings.llm_providers = vec![provider];
    stage.translation(&id, true).await;
    stage.open(PEER).await;
    // What is on screen without a translation is asked for.
    stage.see("THE ENGINE WEAVES PATTERNS").await;
    stage
        .see("you write in Portuguese, they read English")
        .await;
    // Whose words these are is written over them.
    stage.see_exactly("Translation").await;

    stage.send("bom dia").await;
    stage.see("Translation to English, not sent yet").await;
    stage.see("BOM DIA").await;
    assert_eq!(stage.held()[0].typed, "bom dia");
    assert!(stage.ours().is_empty());
    stage.press_button("Send translation").await;
    stage.until_sent(&["BOM DIA"]).await;
    // Under what left is what was written.
    stage.see("bom dia").await;

    // It waits still after a restart, and can go as it was written.
    stage.send("boa noite").await;
    stage.see("BOA NOITE").await;
    stage.restart().await;
    stage.open(PEER).await;
    stage.see("BOA NOITE").await;
    stage.press_button("Send original").await;
    stage.until_sent(&["BOM DIA", "boa noite"]).await;
}

#[tokio::test]
async fn the_guard_judges_the_translation_and_its_card_says_why() {
    let (provider, asked) = provider();
    let id = provider.id.as_str().to_owned();
    let mut stage = Stage::new();
    stage.connect().await;
    stage.app.settings.llm_providers = vec![provider];
    stage.translation(&id, false).await;
    stage.tone_guard(&id).await;
    stage.open(PEER).await;

    // The scenario is written in the plugin's part of its settings.
    stage.configure(TONE);
    let field = stage
        .see_in_view("Formal, always friendly, no swearing")
        .await;
    stage.click(field.center()).await;
    stage
        .turn(vec![Input::Text("Always friendly".into())])
        .await;
    let save = stage.see_in_view("Save").await;
    stage.click(save.center()).await;
    stage.see("Show the compiled questions").await;
    stage.app.page = Page::Chats;

    stage.send("bom dia").await;
    stage.until_sent(&["BOM DIA"]).await;
    stage.until_heard(&asked, "/api/alpha/decisions").await;
    {
        let asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
        let judged = asked.iter().find(|(path, _)| path.contains("decisions"));
        assert_eq!(judged.unwrap().1["state"]["message"], "BOM DIA");
    }

    stage.send("isso é ruim").await;
    stage.see("Checked against the global scenario").await;
    stage.see("ISSO É RUIM").await;
    assert_eq!(stage.ours(), ["BOM DIA"]);
    stage.press_button("Send anyway").await;
    stage.press_button("Send").await;
    stage.until_sent(&["BOM DIA", "ISSO É RUIM"]).await;
}

/// With words of both under a message, above the message box and on the card of
/// a held text, whose translations all failed, a row between the messages and a
/// mark beside the chat's name: an open chat costs nothing, and what failed is
/// asked for again only by the user.
#[tokio::test]
async fn an_open_chat_at_rest_draws_nothing_and_asks_no_provider() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let provider = Provider {
        name: "Out of order".into(),
        kind: Kind::Local,
        endpoint: format!("http://{}/v1", listener.local_addr().unwrap()),
        ..Provider::default()
    };
    let requests = Arc::new(AtomicUsize::new(0));
    let heard = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut part = [0; 4096];
            while !is_whole(&request) {
                let read = stream.read(&mut part).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&part[..read]);
            }
            heard.fetch_add(1, Ordering::Relaxed);
            let answer = "HTTP/1.1 500 No\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
            stream.write_all(answer.as_bytes()).unwrap();
        }
    });
    let id = provider.id.as_str().to_owned();
    let mut stage = Stage::new();
    stage.connect().await;
    stage.app.settings.llm_providers = vec![provider];
    stage.translation(&id, true).await;
    stage.tone_guard(&id).await;
    stage.places().await;
    stage.open(PEER).await;
    stage.see(INACTIVE).await;
    stage.see("they read English").await;
    stage.see("Translation failed").await;
    stage.see("A row of its own").await;
    stage.see_exactly("Delete the row").await;
    stage.send("bom dia").await;
    stage.until_parked().await;
    stage.see("Send original").await;

    // The second message was asked for beside the first, perhaps later.
    stage.sees("Translation failed").await;
    let before = requests.load(Ordering::Relaxed);
    for _ in 0..5 {
        stage.app.actions.push(Action::CloseChat);
        stage
            .until("the chat to close", |stage| stage.app.open_chat.is_none())
            .await;
        stage.open(PEER).await;
        stage.see("Translation failed").await;
    }
    let message_box = crate::ui::conversation::composer_id();
    stage
        .until("the focus of the message box", |stage| {
            stage.ctx.memory(|memory| memory.focused()) == Some(message_box)
        })
        .await;
    stage.sees("Translation failed").await;
    // Nobody types for so long that the caret blinks no more.
    stage.time += 600.0;
    stage.sees("Translation failed").await;
    let mut at_once = 0;
    for _ in 0..40 {
        let output = stage.turn(Vec::new()).await;
        let next = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        at_once += u32::from(next.is_zero());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(at_once, 0, "{:?}", stage.ctx.repaint_causes());
    assert_eq!(requests.load(Ordering::Relaxed), before);
}

/// The chat's own scenario, in a dialog the plugin opens from the menu.
#[tokio::test]
async fn a_dialog_is_opened_by_a_click_and_keeps_what_is_typed() {
    let (provider, _) = provider();
    let id = provider.id.as_str().to_owned();
    let mut stage = Stage::new();
    stage.connect().await;
    stage.app.settings.llm_providers = vec![provider];
    stage.tone_guard(&id).await;
    stage.open(PEER).await;
    stage.see(INACTIVE).await;
    stage.press_button(INACTIVE).await;
    stage
        .until("the dialog", |stage| stage.shared.dialog().is_some())
        .await;
    // Its first field has the focus.
    stage.turn(Vec::new()).await;
    stage.turn(vec![Input::Text("Only rhymes".into())]).await;
    stage.see("Only rhymes").await;
    let save = stage.see_exactly("Save").await;
    stage.click(save.center()).await;
    stage
        .until("the scenario", |stage| {
            let live = stage.shared.live(TONE).unwrap();
            let chat = ChatRef {
                account: stage.app.accounts[0].id.0.clone(),
                chat: PEER.into(),
            };
            stage.shared.with_saved(&live, Some(&chat), |saved| {
                saved("chat-scenario").chat == Some(&json!("Only rhymes"))
            })
        })
        .await;
    // Once it is compiled, or the line would still change under the click.
    stage.see_exactly("This chat's scenario").await;

    // Escape closes it and nothing else.
    if stage.shared.dialog().is_none() {
        stage.press_button("This chat's scenario").await;
        stage
            .until("the dialog", |stage| stage.shared.dialog().is_some())
            .await;
        stage.turn(Vec::new()).await;
    }
    for pressed in [true, false] {
        stage.turn(vec![key(egui::Key::Escape, pressed)]).await;
    }
    assert!(stage.shared.dialog().is_none());
    assert_eq!(stage.app.open_chat.as_deref(), Some(PEER));
}

/// Every call these two make, about a chat the plugin may no longer see.
#[tokio::test]
async fn no_call_about_a_held_text_reaches_past_the_scope() {
    use crate::plugins::host::api::Api;
    use crate::plugins::runtime::{Function, HostCall};
    let (provider, asked) = provider();
    let id = provider.id.as_str().to_owned();
    let mut stage = Stage::new();
    stage.connect().await;
    stage.app.settings.llm_providers = vec![provider];
    stage.translation(&id, true).await;
    stage.send("bom dia").await;
    let ticket = stage.until_parked().await.id;
    let account = stage.app.accounts[0].id.0.clone();
    let api = Api::new(
        Arc::downgrade(&stage.shared),
        stage.shared.live(TRANSLATION).unwrap(),
    );
    let heard = asked.lock().unwrap_or_else(PoisonError::into_inner).len();
    for (what, chat) in [("a locked chat", LOCKED), ("an account left out", PEER)] {
        if chat == PEER {
            stage.shared.files().run(|files| {
                files.set_access(
                    TRANSLATION,
                    Accepted {
                        scope: Scope::Accounts(["other".to_owned()].into()),
                        locked_chats: false,
                        drop_waiting: false,
                    },
                );
            });
            stage
                .until("the access", |stage| {
                    let grant = stage.shared.live(TRANSLATION).unwrap().grant();
                    grant.scope != Scope::EveryAccount
                })
                .await;
        }
        let here = json!({"account": account, "chat": chat});
        let message = json!({"account": account, "chat": chat, "id": "m1"});
        let held = json!({"account": account, "chat": chat, "ticket": ticket});
        let nothing = json!({"type": "Stack", "children": []});
        let cause = "ui.action-1-1";
        let mut requests = vec![
            (Function::ChatsGet, json!({"chat": here})),
            (Function::MessagesRead, json!({"messages": [message]})),
            (
                Function::UiRefresh,
                json!({"anchor": "message-band", "chat": here}),
            ),
            (
                Function::StoreSetSetting,
                json!({"key": "auto", "chat": here, "value": true}),
            ),
            (
                Function::UiSet,
                json!({"anchor": "composer-band@1", "key": here, "tree": nothing, "keep": "stored"}),
            ),
            (
                Function::StoreGet,
                json!({"owner": held, "key": "outgoing"}),
            ),
        ];
        // The ticket is of the open chat, so only its account tells.
        if chat == PEER {
            requests.extend([
                (Function::OutboxStatus, json!({"ticket": ticket})),
                (
                    Function::OutboxResolve,
                    json!({"ticket": ticket, "text": "x", "cause": cause}),
                ),
                (
                    Function::OutboxRestore,
                    json!({"ticket": ticket, "cause": cause}),
                ),
                (
                    Function::UiSet,
                    json!({"anchor": "ticket-band@1", "key": held, "tree": nothing, "keep": "session"}),
                ),
            ]);
        }
        for (function, request) in requests {
            let mut answer = api.call(HostCall {
                function,
                request: request.to_string().into(),
                instance: 0,
                from: None,
            });
            let answer = loop {
                let soon = Duration::from_millis(5);
                if let Ok(answer) = tokio::time::timeout(soon, &mut answer).await {
                    break answer;
                }
                stage.turn(Vec::new()).await;
            };
            let refused = match (function, answer) {
                (Function::MessagesRead, Ok(answer)) => answer.contains(code::OUT_OF_SCOPE),
                (_, Err(error)) => error.code == code::OUT_OF_SCOPE,
                (_, Ok(_)) => false,
            };
            assert!(refused, "{function}, {what}");
        }
    }
    assert_eq!(stage.held().len(), 1, "it waits still");
    let now = asked.lock().unwrap_or_else(PoisonError::into_inner).len();
    assert_eq!(now, heard, "nothing was sent to the provider");
}

/// An edit is translated too, and the plugin hears what was written.
#[tokio::test]
async fn an_edit_carries_what_was_written_to_the_plugin() {
    let (provider, _) = provider();
    let id = provider.id.as_str().to_owned();
    let mut stage = Stage::new();
    stage.connect().await;
    stage.app.settings.llm_providers = vec![provider];
    stage.translation(&id, false).await;
    let own = Message {
        content: Content::text("BOM DIA"),
        ..receipt_tests::own_message("own", FIRST + 90)
    };
    stage.worker.archive.insert_message(&own, None).unwrap();
    stage.open(PEER).await;
    let number = stage.worker.edit_sequence + 1;
    let edit = Command::EditText {
        chat: PEER.into(),
        id: "own".into(),
        text: "boa tarde".into(),
        mentions: Vec::new(),
    };
    stage.worker.handle_command(edit).await;
    // WhatsApp takes it, whatever the client without a network says.
    let deadline = Instant::now() + Duration::from_secs(60);
    while stage.worker.edit_sequence < number {
        assert!(Instant::now() < deadline, "the edit never left");
        stage.turn(Vec::new()).await;
    }
    let settled = Command::EditSettled {
        chat: PEER.into(),
        id: "own".into(),
        generation: number,
        text: "BOA TARDE".into(),
        accepted: Ok((Content::text("BOA TARDE"), Vec::new())),
    };
    stage.worker.handle_command(settled).await;
    assert!(stage.held().is_empty());
    stage.see("BOA TARDE").await;
    stage.see("boa tarde").await;
}

/// A band the user asked for, where `when` would ask for none.
#[tokio::test]
async fn a_message_translated_by_hand_can_be_hidden_from_its_menu() {
    let (provider, _) = provider();
    let id = provider.id.as_str().to_owned();
    let mut stage = Stage::new();
    stage.connect().await;
    stage.app.settings.llm_providers = vec![provider];
    stage.translation(&id, true).await;
    stage.choose_here(TRANSLATION, "auto", json!(false)).await;
    stage.open(PEER).await;
    stage
        .until("the menu", |stage| {
            stage.app.plugins.draws_at(Anchor::MessageMenu)
        })
        .await;
    stage.open_menu(PEER, "m1").await;
    for item in ["Translate", "Portuguese"] {
        let item = stage.see_exactly(item).await;
        stage.click(item.center()).await;
    }
    stage.see("THE ENGINE WEAVES PATTERNS").await;
    stage.open_menu(PEER, "m1").await;
    let item = stage.see_exactly("Hide translation").await;
    stage.click(item.center()).await;
    let deadline = Instant::now() + Duration::from_secs(30);
    while stage.sees("THE ENGINE WEAVES PATTERNS").await {
        if Instant::now() >= deadline {
            let output = stage.turn(Vec::new()).await;
            let (screen, logs) = (painted(&output), stage.logs());
            panic!("it was not hidden: {screen:?}\n{logs}");
        }
    }
}
