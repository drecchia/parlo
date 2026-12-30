//! The pilot's real package against a provider on this computer: everything it
//! needs of the host, from its settings to the transcript in the bubble.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};

use super::*;
use crate::i18n::Locale;
use crate::llm_providers::{Kind, Provider};
use crate::model::{Media, MediaState, Page};

pub(super) const PILOT: &[u8] = include_bytes!(
    "../../../../../tests/fixtures/plugins/parlo.remote-transcription-0.0.1.parlo-plugin"
);
pub(super) const ID: &str = "parlo.remote-transcription";
const VOICE: &[u8] = b"OggS a synthetic recording";
const SAID: &str = "The engine weaves algebraic patterns";

/// A provider that answers each request with the next of `answers`, and hands
/// over what it was asked.
fn provider(answers: Vec<(&'static str, String)>) -> (Provider, Receiver<String>) {
    slow_provider(answers, Duration::ZERO)
}

/// The same, which answers `after` it heard the request. What it hears of a
/// request that is given up meanwhile is `"gone"`.
fn slow_provider(
    answers: Vec<(&'static str, String)>,
    after: Duration,
) -> (Provider, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let (asked, requests) = channel();
    std::thread::spawn(move || {
        for (status, body) in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut part = [0; 4096];
            loop {
                let read = stream.read(&mut part).unwrap();
                request.extend_from_slice(&part[..read]);
                if read == 0 || is_whole(&request) {
                    break;
                }
            }
            let _ = asked.send(String::from_utf8_lossy(&request).into_owned());
            if !after.is_zero() {
                stream.set_read_timeout(Some(after)).unwrap();
                // Nothing more is sent, so what ends this is the other side.
                let gone = match stream.read(&mut part) {
                    Ok(_) => true,
                    Err(error) => !matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ),
                };
                if gone {
                    let _ = asked.send("gone".into());
                    continue;
                }
            }
            write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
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
    (provider, requests)
}

pub(super) fn is_whole(request: &[u8]) -> bool {
    let text = String::from_utf8_lossy(request);
    let Some((head, _)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let length: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().unwrap())
        })
        .unwrap_or(0);
    request.len() >= head.len() + 4 + length
}

fn transcript(text: &str) -> (&'static str, String) {
    ("200 OK", serde_json::json!({ "text": text }).to_string())
}

impl Stage {
    /// A voice message, with its file here or not.
    pub(super) fn voice(&self, id: &str, at: i64, file: bool) -> Message {
        let path = self.folder.path().join(format!("{id}.ogg"));
        if file {
            std::fs::write(&path, VOICE).unwrap();
        }
        Message {
            content: Content::Audio {
                media: Media {
                    mime: "audio/ogg".into(),
                    size: VOICE.len() as u64,
                    width: None,
                    height: None,
                    album: None,
                    path: file.then_some(path),
                    state: MediaState::Idle,
                },
                seconds: Some(3),
                voice_note: true,
                waveform: Vec::new(),
            },
            ..message(PEER, id, at)
        }
    }

    /// Such a message arrives now.
    pub(super) fn hears(&mut self, id: &str, at: i64, file: bool) {
        let voice = self.voice(id, at, file);
        // As an event from the phone is handled.
        let batched = self.worker.open_batch();
        assert!(self.worker.archive_message(voice, None, None, false));
        self.worker.close_batch(batched);
    }

    async fn set(&mut self, key: &'static str, value: &str) {
        let value = value.to_owned();
        let wanted = serde_json::Value::from(value.as_str());
        let saved = wanted.clone();
        self.shared
            .files()
            .run(move |files| files.set_setting(ID, key, saved));
        self.until("the setting", |stage| {
            let live = stage.shared.live(ID).unwrap();
            stage
                .shared
                .with_saved(&live, None, |saved| saved(key).app == Some(&wanted))
        })
        .await;
    }

    fn chat(&self, chat: &str) -> ChatRef {
        ChatRef {
            account: self.app.accounts[0].id.0.clone(),
            chat: chat.into(),
        }
    }

    /// What this chat has saved for `auto`, as the host answers it.
    fn switch_of(&self, chat: &str) -> Option<serde_json::Value> {
        let live = self.shared.live(ID)?;
        self.shared
            .with_saved(&live, Some(&self.chat(chat)), |saved| {
                saved("auto").chat.cloned()
            })
    }

    /// The user switches the chat on.
    async fn switch_on(&mut self, chat: &str) {
        let op = Op::SetSetting {
            plugin: ID.into(),
            key: "auto".into(),
            chat: chat.into(),
            value: true.into(),
            reply: None,
        };
        self.worker
            .handle_command(Command::Plugin(Box::new(op)))
            .await;
        assert_eq!(self.switch_of(chat), Some(true.into()));
    }

    /// The user switches every chat on, on the plugin's page.
    async fn set_on_everywhere(&mut self) {
        self.shared
            .files()
            .run(|files| files.set_setting(ID, "auto", true.into()));
        self.until("the switch", |stage| {
            let live = stage.shared.live(ID).unwrap();
            stage
                .shared
                .with_saved(&live, None, |saved| saved("auto").app == Some(&true.into()))
        })
        .await;
    }

    /// Turns until the provider says something.
    async fn hear_from(&mut self, requests: &Receiver<String>) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(heard) = requests.try_recv() {
                return heard;
            }
            assert!(Instant::now() < deadline, "the provider heard nothing");
            self.turn(Vec::new()).await;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Longer than a request ever took to leave here.
    async fn hears_nothing(&mut self, requests: &Receiver<String>) {
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            self.turn(Vec::new()).await;
            assert!(requests.try_recv().is_err(), "nothing was to be sent");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn pilot(&mut self, provider: Provider) {
        let id = provider.id.as_str().to_owned();
        self.app.settings.llm_providers = vec![provider];
        self.install_from(PILOT, ID).await;
        self.until("the pilot's menus", |stage| {
            stage.app.plugins.draws_at(Anchor::MessageMenu)
                && stage.app.plugins.draws_at(Anchor::ChatMenu)
        })
        .await;
        self.set("provider", &id).await;
    }
}

#[tokio::test]
async fn a_voice_message_is_transcribed_when_the_user_asks() {
    let (provider, requests) = provider(vec![transcript(SAID)]);
    let mut stage = Stage::new();
    stage.hears("v1", FIRST + 120, true);
    stage.open(PEER).await;

    // Without a provider it offers nothing, and nothing is sent.
    let picked = provider.id.as_str().to_owned();
    stage.app.settings.llm_providers = vec![provider];
    stage.install_from(PILOT, ID).await;
    stage
        .until("the pilot's menu", |stage| {
            stage.app.plugins.draws_at(Anchor::MessageMenu)
        })
        .await;
    stage.open_menu(PEER, "v1").await;
    assert!(!stage.sees("Transcribe").await);
    stage.close_menu().await;

    stage.set("provider", &picked).await;
    stage.open_menu(PEER, "v1").await;
    let item = stage.see("Transcribe").await;
    stage.click(item.center()).await;
    stage.see(SAID).await;

    let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        request.starts_with("POST /v1/audio/transcriptions "),
        "{request}"
    );
    assert!(request.contains("OggS a synthetic recording"), "{request}");
    assert!(request.contains("whisper-1"), "{request}");
    assert!(
        !request.to_lowercase().contains("authorization:"),
        "{request}"
    );
    // Nothing of the message but its sound.
    assert!(!request.contains("v1.ogg"), "{request}");

    // The plugin's own words are in the reader's language.
    stage.app.locale = Locale::PortugueseBrazil;
    stage.see("Transcrição").await;

    // A text message has no such item.
    stage.app.open_message_menu = Some((PEER.into(), "m1".into()));
    stage.see("Copiar ID da mensagem").await;
    assert!(!stage.sees("Transcrever").await);

    stage.restart().await;
    stage.open(PEER).await;
    stage.see(SAID).await;
}

#[tokio::test]
async fn a_new_voice_message_is_transcribed_where_the_chat_is_switched_on() {
    let (provider, requests) = provider(vec![transcript(SAID)]);
    let mut stage = Stage::new();
    stage.open(PEER).await;
    stage.pilot(provider).await;

    stage.hears("v1", FIRST + 120, true);
    assert!(!stage.sees("Transcri").await, "off until switched on");

    // The switch of this chat, in its info panel.
    stage.app.actions.push(Action::OpenInfo(PEER.into()));
    let label = stage.see("Auto-transcribe incoming voice messages").await;
    let note = stage.see("Only for this chat, by Transcription.").await;
    assert!(note.top() > label.top());
    stage
        .click(egui::pos2(note.left() + 12.0, note.bottom() + 14.0))
        .await;
    stage
        .until("the chat's switch", |stage| {
            stage.switch_of(PEER) == Some(true.into())
        })
        .await;

    stage.hears("v2", FIRST + 180, true);
    stage.see(SAID).await;
    let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(request.contains("OggS a synthetic recording"));
}

#[tokio::test]
async fn what_goes_wrong_is_said_in_the_bubble_and_can_be_tried_again() {
    let (provider, requests) = provider(vec![
        ("401 Unauthorized", "a secret answer".into()),
        transcript(SAID),
    ]);
    let mut stage = Stage::new();
    // Its file is not here, and the account is not connected.
    stage.hears("v1", FIRST + 120, false);
    stage.open(PEER).await;
    stage.pilot(provider).await;
    stage.open_menu(PEER, "v1").await;
    let item = stage.see("Transcribe").await;
    stage.click(item.center()).await;
    stage.see("Could not download the voice message").await;
    assert!(requests.try_recv().is_err(), "nothing was sent");

    // Once it is here, the provider refuses, then answers.
    let path = stage.folder.path().join("v1.ogg");
    std::fs::write(&path, VOICE).unwrap();
    stage
        .worker
        .archive
        .put_media_path_at(PEER, "v1", None, Some(&path))
        .unwrap();
    let again = stage.see("Try again").await;
    stage.click(again.center()).await;
    stage.see("HTTP 401").await;
    assert!(!stage.sees("a secret answer").await);
    let again = stage.see("Try again").await;
    stage.click(again.center()).await;
    stage.see(SAID).await;
}

/// Two calls for a file wait for one download, and get what it brings.
#[tokio::test]
async fn a_file_that_is_not_here_is_downloaded_for_the_plugin() {
    let (provider, _requests) = provider(Vec::new());
    let mut stage = Stage::new();
    stage.hears("v1", FIRST + 120, false);
    stage.open(PEER).await;
    stage.pilot(provider).await;
    let live = stage.shared.live(ID).unwrap();
    let mut gate = std::mem::take(&mut stage.worker.plugins);
    gate.online = true;
    let (commands, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let mut answers = Vec::new();
    for manual in [false, true] {
        let (reply, answer) = tokio::sync::oneshot::channel();
        answers.push(answer);
        let op = Op::EnsureLocal {
            live: Arc::clone(&live),
            message: MessageRef {
                account: stage.app.accounts[0].id.0.clone(),
                chat: PEER.into(),
                id: "v1".into(),
            },
            manual,
            reply,
        };
        gate.handle(&stage.worker.archive, &str::to_owned, &commands, op);
        assert!(matches!(
            sent.try_recv(),
            Ok(Command::Download { manual: asked, card: None, message, .. })
                if asked == manual && message == "v1"
        ));
    }
    let path = stage.folder.path().join("v1.ogg");
    let arrived = Event::Media {
        card: None,
        chat: PEER.into(),
        message: "v1".into(),
        result: Ok(path.clone()),
    };
    gate.tap(&stage.worker.archive, &arrived);
    for answer in answers {
        let (message, file, _) = answer.await.unwrap().unwrap();
        assert_eq!((message.id.as_str(), &file), ("v1", &path));
    }
}

#[tokio::test]
async fn the_page_sets_what_the_plugin_declares_and_guards_its_provider() {
    let (provider, _requests) = provider(Vec::new());
    let mut stage = Stage::new();
    stage.pilot(provider).await;
    stage.app.actions.push(Action::Open(Page::Settings));
    stage
        .app
        .actions
        .push(Action::SearchSettings("Plugins".into()));
    stage.see("On this computer").await;
    stage.see("Auto-transcribe incoming voice messages").await;
    // What is typed into the model's field is saved as it is typed.
    let label = stage.see("Model").await;
    let model = egui::Id::unique("plugin-setting").with((ID, "model"));
    let field = stage.ctx.read_response(model).unwrap().rect;
    assert!(field.top() < label.bottom() + 60.0);
    stage.click(field.center()).await;
    stage.turn(vec![Input::Text("large-v3".into())]).await;
    stage
        .until("the model", |stage| {
            let live = stage.shared.live(ID).unwrap();
            stage.shared.with_saved(&live, None, |saved| {
                saved("model").app == Some(&"large-v3".into())
            })
        })
        .await;

    // It may use the provider the user picked, and only while it is there.
    let live = stage.shared.live(ID).unwrap();
    let id = stage.app.settings.llm_providers[0].id.as_str().to_owned();
    assert!(stage.shared.provider_of(&live, &id).is_ok());
    let other = stage.shared.provider_of(&live, "another").unwrap_err();
    assert_eq!(other.code, code::CAPABILITY_DENIED);
    stage.app.settings.llm_providers.clear();
    stage.see("There is no provider yet").await;
    let removed = stage.shared.provider_of(&live, &id).unwrap_err();
    assert_eq!(removed.code, code::PROVIDER_UNKNOWN);
}

/// The switch in the chat's menu is the same one.
#[tokio::test]
async fn the_chat_menu_switches_a_chat_on_and_off() {
    let (provider, _requests) = provider(Vec::new());
    let mut stage = Stage::new();
    stage.pilot(provider).await;
    for on in [true, false] {
        stage.open_chat_menu("Ada").await;
        let item = stage.see("Auto-transcribe incoming voice messages").await;
        stage.click(item.center()).await;
        stage
            .until("the chat's switch", |stage| {
                stage.switch_of(PEER) == Some(on.into())
            })
            .await;
        assert!(!stage.sees("Archive").await, "the menu closed");
    }
}

/// A saved key goes in the request's header and nowhere else.
#[tokio::test]
async fn a_saved_key_is_only_in_the_header() {
    const SECRET: &str = "sk-synthetic-0123456789";
    let (mut provider, requests) = provider(vec![transcript(SAID)]);
    provider.kind = Kind::OpenAi;
    crate::llm_providers::keys::save(&provider.id, &provider.origin(), SECRET).unwrap();
    let mut stage = Stage::new();
    stage.hears("v1", FIRST + 120, true);
    stage.open(PEER).await;
    stage.pilot(provider).await;
    stage.open_menu(PEER, "v1").await;
    let item = stage.see("Transcribe").await;
    stage.click(item.center()).await;
    stage.see(SAID).await;
    let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
    let with_key: Vec<_> = request
        .lines()
        .filter(|line| line.contains(SECRET))
        .collect();
    let [header] = with_key.as_slice() else {
        panic!("the key is in one line");
    };
    assert!(header.eq_ignore_ascii_case(&format!("authorization: Bearer {SECRET}")));
    let (head, _) = request.split_once("\r\n\r\n").unwrap();
    assert!(head.contains(SECRET));
}

/// A chat that is only cleared keeps its switch; one that is deleted does not,
/// so that nothing is sent when its contact writes again.
#[tokio::test]
async fn a_deleted_chat_forgets_its_switch_and_a_cleared_one_keeps_it() {
    let (provider, requests) = provider(vec![transcript(SAID), transcript("Not to be sent")]);
    let mut stage = Stage::new();
    stage.pilot(provider).await;
    stage.switch_on(PEER).await;

    assert!(stage.worker.empty_chat(PEER, FIRST + 100, false, true));
    assert_eq!(stage.switch_of(PEER), Some(true.into()));
    stage.hears("v1", FIRST + 120, true);
    stage.open_at(PEER, "v1").await;
    stage.see(SAID).await;
    requests.recv_timeout(Duration::from_secs(5)).unwrap();

    stage.worker.remove_chat(PEER, FIRST + 200, false);
    stage.hears("v2", FIRST + 300, true);
    stage.hears_nothing(&requests).await;
    assert_eq!(stage.switch_of(PEER), None);
}

/// A new chat's first message can be filed before the window hears of the chat.
#[tokio::test]
async fn the_first_message_of_a_new_chat_is_heard_of_outside_a_batch_too() {
    const NEW: &str = "15550004444@s.whatsapp.net";
    let (provider, requests) = provider(vec![transcript(SAID)]);
    let mut stage = Stage::new();
    stage.pilot(provider).await;
    stage.set_on_everywhere().await;
    let voice = Message {
        chat: NEW.into(),
        sender: NEW.into(),
        ..stage.voice("v1", FIRST + 120, true)
    };
    assert!(stage.worker.archive_message(voice, None, None, false));
    assert!(stage.hear_from(&requests).await.starts_with("POST "));
}

/// The switches of a removed plugin do not come back with it, while another
/// plugin keeps the host up.
#[tokio::test]
async fn a_plugin_removed_with_its_data_comes_back_without_its_switches() {
    let (provider, _requests) = provider(Vec::new());
    let mut stage = Stage::new();
    stage.install().await;
    stage.pilot(provider).await;
    stage.switch_on(PEER).await;
    stage.shared.files().run(|files| files.uninstall(ID, true));
    stage
        .until("the removal", |stage| {
            stage.shared.live(ID).is_none() && !stage.shared.is_removing()
        })
        .await;
    stage.install_from(PILOT, ID).await;
    assert_eq!(stage.switch_of(PEER), None);
}

/// A privacy id that turns out to be a number takes its switch along.
#[tokio::test]
async fn a_chat_merged_into_its_number_keeps_its_switch() {
    const LID: &str = "167650256810099@lid";
    const NUMBER: &str = "15550003333@s.whatsapp.net";
    let (provider, _requests) = provider(Vec::new());
    let mut stage = Stage::new();
    stage.worker.archive.ensure_chat(LID, "Edsger").unwrap();
    stage
        .worker
        .archive
        .insert_message(&message(LID, "m1", FIRST), None)
        .unwrap();
    stage.worker.emit_chats();
    stage.pilot(provider).await;
    stage.switch_on(LID).await;
    stage
        .worker
        .learn_pair(&LID.parse().unwrap(), &NUMBER.parse().unwrap());
    stage.worker.emit_chats();
    assert_eq!(stage.switch_of(NUMBER), Some(true.into()));
}

/// What arrives before the host has read which plugins are on, and while the
/// code of one is made ready, waits for it.
#[tokio::test]
async fn a_message_that_comes_while_a_plugin_starts_waits_for_it() {
    let (provider, requests) = provider(vec![transcript("The first"), transcript("The second")]);
    let mut stage = Stage::new();
    stage.pilot(provider.clone()).await;
    stage.switch_on(PEER).await;
    stage.held.store(true, Ordering::Relaxed);
    stage.restart().await;
    stage.app.settings.llm_providers = vec![provider];

    // The window tells the worker before the first frame.
    let shared = Arc::clone(&stage.shared);
    stage.app.tell_accounts(&shared);
    stage.work().await;
    stage.hears("v1", FIRST + 120, true);
    stage
        .until("the pilot", |stage| stage.shared.live(ID).is_some())
        .await;
    stage.open(PEER).await;
    stage.hears("v2", FIRST + 180, true);
    assert!(requests.try_recv().is_err());
    assert!(stage.shared.engine().status(ID).is_none());

    stage.held.store(false, Ordering::Relaxed);
    stage.see("The first").await;
    stage.see("The second").await;
}

/// Deleting a chat ends what is being sent of it.
#[tokio::test]
async fn deleting_a_chat_ends_the_upload_under_way() {
    let (provider, requests) = slow_provider(vec![transcript(SAID)], Duration::from_secs(20));
    let mut stage = Stage::new();
    stage.pilot(provider).await;
    stage.switch_on(PEER).await;
    stage.hears("v1", FIRST + 120, true);
    stage
        .until("the request", |stage| {
            stage
                .shared
                .engine()
                .status(ID)
                .is_some_and(|status| status.running)
        })
        .await;
    let request = stage.hear_from(&requests).await;
    assert!(request.starts_with("POST "));
    stage.worker.remove_chat(PEER, FIRST + 200, false);
    let started = Instant::now();
    assert_eq!(stage.hear_from(&requests).await, "gone");
    assert!(started.elapsed() < Duration::from_secs(8));
}

/// After an unlink the locks of the next phone are not known: what comes
/// before they are waits for them.
#[tokio::test]
async fn after_an_unlink_messages_wait_for_the_locks() {
    let (provider, requests) = provider(vec![transcript(SAID)]);
    let mut stage = Stage::new();
    stage.pilot(provider).await;
    stage.set_on_everywhere().await;
    stage.worker.on_logged_out().await;
    stage.hears("v1", FIRST + 120, true);
    assert!(!stage.sees(SAID).await);
    assert!(
        requests.try_recv().is_err(),
        "not before the locks are known"
    );
    stage.worker.privacy_ready = true;
    stage.worker.emit_chats();
    stage.hear_from(&requests).await;
    stage
        .until("the transcript", |stage| stage.records() > 0)
        .await;
}

/// What was paid for is filed, though Parlo is told to end meanwhile.
#[tokio::test]
async fn a_transcript_that_arrives_while_parlo_ends_is_kept() {
    let (provider, requests) = slow_provider(vec![transcript(SAID)], Duration::from_millis(400));
    let mut stage = Stage::new();
    stage.pilot(provider).await;
    stage.switch_on(PEER).await;
    stage.hears("v1", FIRST + 120, true);
    stage.hear_from(&requests).await;
    stage.restart().await;
    stage.open(PEER).await;
    stage.see(SAID).await;
}

/// A plugin turned on while another is finds what it kept for whole chats.
#[tokio::test]
async fn a_plugin_enabled_later_draws_what_it_had_stored_for_a_chat() {
    let (provider, _requests) = provider(Vec::new());
    let mut stage = Stage::new();
    stage.install().await;
    stage.pilot(provider).await;
    let json = r#"{"items":[{"label":"Kept for this chat","action":"a"}]}"#.to_owned();
    let drawing = tree::parse(Anchor::ChatMenu, &json).unwrap();
    let (reply, answer) = tokio::sync::oneshot::channel();
    let op = Op::SetTree {
        set: Box::new(SetTree {
            live: stage.shared.live(ID).unwrap(),
            anchor: Anchor::ChatMenu,
            key: UiKey::Chat(stage.chat(PEER)),
            tree: Some((json, drawing)),
            keep: Keep::Stored,
            began: None,
        }),
        reply,
    };
    stage
        .worker
        .handle_command(Command::Plugin(Box::new(op)))
        .await;
    answer.await.unwrap().unwrap();
    stage
        .shared
        .files()
        .run(|files| files.set_enabled(ID, false));
    stage
        .until("the end", |stage| stage.shared.live(ID).is_none())
        .await;
    stage.restart().await;
    stage
        .until("the sample", |stage| {
            stage.app.plugins.draws_at(Anchor::MessageMenu)
        })
        .await;
    assert!(!stage.app.plugins.draws_at(Anchor::ChatMenu));
    stage
        .shared
        .files()
        .run(|files| files.set_enabled(ID, true));
    stage
        .until("the pilot's menu", |stage| {
            stage.app.plugins.draws_at(Anchor::ChatMenu)
        })
        .await;
    assert!(!stage.sees("nothing").await);
    stage.open_chat_menu("Ada").await;
    stage.see("Kept for this chat").await;
}

/// Every call, delivery and anchor, for a locked chat and for an account the
/// user left out.
#[tokio::test]
async fn nothing_reaches_a_locked_chat_or_an_account_out_of_scope() {
    use crate::plugins::host::api::Api;
    use crate::plugins::runtime::{Function, HostCall};
    use crate::plugins::types::{
        Batch, EnsureLocal, Local, Op as RecordOp, Owner, Page as Records, Query, Record,
        RecordRef, SettingRef, Transcribe,
    };

    async fn ask(
        stage: &mut Stage,
        api: &Api,
        function: Function,
        request: impl serde::Serialize,
    ) -> Result<String, Error> {
        let mut answer = api.call(HostCall {
            function,
            request: serde_json::to_string(&request).unwrap().into(),
            instance: 0,
            from: None,
        });
        loop {
            if let Ok(answer) = tokio::time::timeout(Duration::from_millis(5), &mut answer).await {
                return answer;
            }
            stage.turn(Vec::new()).await;
        }
    }
    async fn access(stage: &mut Stage, scope: Scope, locked_chats: bool) {
        let wanted = scope.clone();
        stage.shared.files().run(move |files| {
            files.set_access(
                ID,
                Accepted {
                    scope,
                    locked_chats,
                    drop_waiting: false,
                },
            );
        });
        stage
            .until("the access", |stage| {
                let grant = stage.shared.live(ID).unwrap().grant();
                grant.scope == wanted && grant.locked_chats == locked_chats
            })
            .await;
    }

    let (provider, requests) = provider(vec![transcript(SAID)]);
    let provider_id = provider.id.as_str().to_owned();
    let mut stage = Stage::new();
    stage.hears("v1", FIRST + 120, true);
    stage.pilot(provider).await;
    let live = stage.shared.live(ID).unwrap();
    let api = Api::new(Arc::downgrade(&stage.shared), live);
    let band: serde_json::Value = serde_json::json!({"type": "Text", "markup": "a"});
    let menu = serde_json::json!({"items": [{"label": "a", "action": "a"}]});
    let owned = |stage: &Stage, chat: &str| RecordRef {
        account: None,
        owner: Owner::Chat(stage.chat(chat)),
        key: "secret".into(),
    };
    let account = stage.app.accounts[0].id.0.clone();
    let request = EnsureLocal {
        message: MessageRef {
            account: account.clone(),
            chat: PEER.into(),
            id: "v1".into(),
        },
        manual: true,
    };
    let blob = ask(&mut stage, &api, Function::EnsureLocal, request)
        .await
        .unwrap();
    let Local { blob, .. } = serde_json::from_str(&blob).unwrap();

    // Something is kept in the locked chat, from when that was allowed.
    access(&mut stage, Scope::EveryAccount, true).await;
    let put = |stage: &Stage, chat: &str| Batch {
        ops: vec![RecordOp::Put(Record::new(owned(stage, chat), 1.into()))],
    };
    let batch = put(&stage, LOCKED);
    ask(&mut stage, &api, Function::StoreBatch, batch)
        .await
        .unwrap();
    access(&mut stage, Scope::EveryAccount, false).await;

    for (what, chat) in [("a locked chat", LOCKED), ("an account left out", PEER)] {
        if chat == PEER {
            let other = Scope::Accounts(["other".to_owned()].into());
            access(&mut stage, other, false).await;
        }
        let message = MessageRef {
            account: account.clone(),
            chat: chat.into(),
            id: "m1".into(),
        };
        let here = stage.chat(chat);
        let mut asked = 0;
        for function in Function::ALL {
            let requests: Vec<serde_json::Value> = match function {
                Function::EnsureLocal => vec![json(&EnsureLocal {
                    message: message.clone(),
                    manual: true,
                })],
                Function::StoreGet => vec![json(&owned(&stage, chat))],
                Function::StoreBatch => vec![json(&put(&stage, chat))],
                Function::StoreSetting => vec![json(&SettingRef {
                    key: "auto".into(),
                    chat: Some(here.clone()),
                })],
                Function::StoreList => {
                    // It answers with what may be seen, which is nothing.
                    let query = Query {
                        owner: Some(Owner::Chat(here.clone())),
                        limit: Some(10),
                        ..Query::default()
                    };
                    match ask(&mut stage, &api, function, query).await {
                        Ok(page) => {
                            let page: Records = serde_json::from_str(&page).unwrap();
                            assert_eq!(page.records.len(), 0, "{what}");
                        }
                        Err(error) => assert_eq!(error.code, code::OUT_OF_SCOPE, "{what}"),
                    }
                    asked += 1;
                    continue;
                }
                Function::UiSet => [Anchor::MessageBand, Anchor::MessageMenu, Anchor::ChatMenu]
                    .into_iter()
                    .map(|anchor| {
                        let key = if anchor == Anchor::ChatMenu {
                            json(&here)
                        } else {
                            json(&message)
                        };
                        let tree = if anchor.is_menu() { &menu } else { &band };
                        serde_json::json!({
                            "anchor": anchor.literal(), "key": key, "tree": tree, "keep": "session",
                        })
                    })
                    .collect(),
                // The file was given out while its chat was open to the
                // plugin; for the locked chat there never is one.
                Function::Transcribe if chat == PEER => vec![json(&Transcribe {
                    provider: provider_id.clone(),
                    model: String::new(),
                    blob: blob.clone(),
                    options: None,
                })],
                Function::StoreSetSetting => vec![serde_json::json!({
                    "key": "auto", "chat": here, "value": true,
                })],
                Function::UiRefresh => vec![serde_json::json!({
                    "anchor": "message-band", "chat": here,
                })],
                Function::Transcribe => continue,
                // About no chat, or of the plugins that hold sends.
                Function::HostInfo
                | Function::HostSleep
                | Function::LlmChat
                | Function::LlmRequest
                | Function::UiToast
                | Function::UiOpen
                | Function::UiClose
                | Function::MessagesRead
                | Function::ChatsGet
                | Function::OutboxStatus
                | Function::OutboxResolve
                | Function::OutboxRestore
                | Function::OutboxSend
                | Function::OutboxWithdraw
                | Function::ComposerCompareAndSet
                | Function::UiCopy
                | Function::HttpFetch
                | Function::ProcessRun
                | Function::ProcessFile
                | Function::LegacyRead
                | Function::LegacyFinish
                | Function::ChatsAccounts
                | Function::ScheduleSet
                // Tested with what other programs ask, and with calls.
                | Function::MediaCreate
                | Function::MediaOpen
                | Function::FilesList
                | Function::FilesOpen
                | Function::FilesCreate
                | Function::FilesWriteAtomic
                | Function::FilesSaveAs
                | Function::FilesOpenExternal
                | Function::CallsAudio
                | Function::CallsPause
                | Function::ServeInput
                | Function::ServeRespond
                | Function::ChatsList
                | Function::ChatsContact
                | Function::ChatsLookupPhone
                | Function::MessagesQuery
                | Function::ManageMarkRead => {
                    asked += 1;
                    continue;
                }
            };
            for request in requests {
                let refused = ask(&mut stage, &api, function, request).await;
                assert_eq!(
                    refused.unwrap_err().code,
                    code::OUT_OF_SCOPE,
                    "{function}, {what}"
                );
                asked += 1;
            }
        }
        assert!(asked >= Function::ALL.len(), "{what}: {asked}");
    }

    // Nothing is offered, delivered or drawn.
    let name = stage.app.chat(PEER).unwrap().name.clone();
    stage.open_chat_menu(&name).await;
    assert!(!stage.sees("Auto-transcribe").await);
    stage.close_menus().await;
    stage.set_on_everywhere().await;
    stage.hears("v2", FIRST + 180, true);
    stage.hears_nothing(&requests).await;
    stage.open(PEER).await;
    stage.open_menu(PEER, "v1").await;
    assert!(!stage.sees("Transcribe").await);
    stage.close_menu().await;
}

fn json(value: &impl serde::Serialize) -> serde_json::Value {
    serde_json::to_value(value).unwrap()
}

/// The manifest says "voice messages", and the user agreed to that.
#[tokio::test]
async fn a_band_for_a_message_the_manifest_leaves_out_is_refused() {
    use crate::plugins::host::api::Api;
    use crate::plugins::runtime::{Function, HostCall};
    let (provider, _requests) = provider(Vec::new());
    let mut stage = Stage::new();
    stage.hears("v1", FIRST + 120, true);
    stage.pilot(provider).await;
    let api = Api::new(
        Arc::downgrade(&stage.shared),
        stage.shared.live(ID).unwrap(),
    );
    let band = serde_json::json!({"type": "Text", "markup": "drawn"});
    let nothing = serde_json::Value::Null;
    for (id, tree, refusal) in [
        ("m1", &band, Some(code::OUT_OF_SCOPE)),
        ("m1", &nothing, None),
        ("v1", &band, None),
    ] {
        let mut answer = api.call(HostCall {
            function: Function::UiSet,
            request: serde_json::json!({
                "anchor": "message-band", "tree": tree, "keep": "session",
                "key": MessageRef {
                    account: stage.app.accounts[0].id.0.clone(),
                    chat: PEER.into(),
                    id: id.into(),
                },
            })
            .to_string()
            .into(),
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
        let code = answer.err().map(|error| error.code);
        assert_eq!(code.as_deref(), refusal, "{id}");
    }
    stage.open(PEER).await;
    stage.see("drawn").await;
}
