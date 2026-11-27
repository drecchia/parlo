//! Compiles only: a plugin that uses every draft name of phase 6 once, as an
//! author would write it. `every_name_of_phase_5.rs` still has to build.

use std::collections::BTreeMap;

use parlo_plugin::types::{
    Arg, CallAudio, CallPhase, CliEnd, CliRun, CreateFile, Error, Event, Folder, Frames,
    GetContact, Hook, HookSender, HttpRequest, HttpResponse, Keep, Label, ListChats, ListFiles,
    LookupPhone, MarkRead, NewBlob, Node, OpenBlob, OpenFile, OpenOutside, Owner, PauseCall,
    QueryMessages, Record, RecordRef, SaveFile, SetTree, SettingRef, Side, Sound, Span, Star, Tone,
    Tree, UiAction, UiKey, Verdict, WriteFile, code, draft, draft::option,
};
use parlo_plugin::{
    Delivery, Plugin, bytes, calls, chats, files, has, manage, media, messages, read_all,
    read_some, serve, spawn, store, stream, ui,
};
use serde_json::json;

struct EveryName;
parlo_plugin::export!(EveryName);

const NAMES: [&str; 31] = [
    "calls.audio",
    "calls.pause",
    "media.create",
    "media.open",
    "files.list",
    "files.open",
    "files.create",
    "files.write-atomic",
    "files.save-as",
    "files.open-external",
    "serve.input",
    "serve.respond",
    "chats.list",
    "chats.contact",
    "chats.lookup-phone",
    "messages.query",
    "manage.mark-read",
    "event:call.changed@1",
    "anchor:call-band@1",
    "anchor:listeners@1",
    "anchor:cli@1",
    "component:AudioPlayer@1",
    "option:Label.seconds@1",
    "option:store.batch.call@1",
    "option:chats.get.details@1",
    "option:settings.folder@1",
    "option:hook.sender@1",
    "option:plugin.one-switch@1",
    // Older ones that the plugin below also calls.
    "store.setting",
    "store.batch",
    "ui.set",
];

async fn folder() -> Result<Folder, Error> {
    let setting = SettingRef {
        key: "folder".to_owned(),
        chat: None,
    };
    let folders: Option<Vec<Folder>> = store::setting(&setting).await?;
    let writable = folders.into_iter().flatten().find(|folder| folder.writable);
    writable.ok_or_else(|| Error::new(code::NOT_FOUND, "there is no folder"))
}

/// Writes both sides of a call into a file as they come.
async fn record(account: String, call: String, root: String) -> Result<u64, Error> {
    let mut sound = calls::audio(&CallAudio { account, call }).await?;
    let (mut writer, body) = stream();
    spawn(async move {
        let mut frames = Frames::default();
        while let Some(piece) = read_some(&mut sound, 16 << 10).await {
            frames.push(&piece);
            for frame in frames.by_ref() {
                let late = calls::clock_us().saturating_sub(frame.ended_us);
                let ours = frame.side == Side::Ours && late < 1_000_000;
                let samples = frame.samples.into_iter();
                let bytes =
                    samples.flat_map(|sample| if ours { sample.to_le_bytes() } else { [0; 2] });
                if !writer.write_all(bytes.collect()).await.is_empty() {
                    return;
                }
            }
        }
    });
    let path = "2026/call.raw".to_owned();
    let written = files::create(&CreateFile { root, path }, body).await?;
    Ok(written.size)
}

fn band(root: String, seconds: u64) -> Node {
    let label = Label::with("Recorded, {length}", [("length", Arg::Length { seconds })]);
    let span = Span {
        text: label,
        tone: Tone::Secondary,
        strong: false,
        background: None,
        strike: false,
    };
    let player = Node::AudioPlayer {
        sources: vec![Sound::File {
            root,
            path: "2026/call.raw".to_owned(),
        }],
        seconds: Some(seconds),
    };
    Node::Stack {
        row: false,
        align: None,
        children: vec![Node::text(vec![span]), player],
    }
}

impl Plugin for EveryName {
    async fn transform(_: Delivery, hook: Hook) -> Result<Verdict, Error> {
        let (text, mentions) = match hook.sender {
            None => {
                let at = hook.created_at.unwrap_or_default();
                (Some(format!("{}\nAda, {at}", hook.text)), None)
            }
            // Not what another program made, but what the user confirmed.
            Some(HookSender { confirmed: true }) => (Some(hook.text), None),
            Some(_) => (None, None),
        };
        Ok(Verdict::Continue { text, mentions })
    }

    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        let Event::CallChanged(call) = event else {
            return Ok(());
        };
        let (CallPhase::Active, true, Some(at)) = (call.phase, call.audio, call.at()) else {
            return Ok(());
        };
        let folder = folder().await?;
        let size = record(at.account.clone(), at.call.clone(), folder.root.clone()).await?;
        files::write_atomic(&WriteFile {
            root: folder.root.clone(),
            path: "2026/call.json".to_owned(),
            text: json!({ "size": size }).to_string(),
        })
        .await?;
        store::batch(vec![parlo_plugin::types::Op::Put(Record::new(
            RecordRef::new(Owner::Call(at.clone()), "recording"),
            json!(size),
        ))])
        .await?;
        ui::set(&SetTree {
            anchor: draft::CALL_BAND.to_owned(),
            key: UiKey::Call(at),
            tree: Some(Tree::Band(band(folder.root, size / 32_000))),
            keep: Keep::Stored,
            at: None,
        })
        .await
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        if let UiKey::Call(call) = action.key {
            return calls::pause(&PauseCall {
                account: call.account,
                call: call.call,
                paused: true,
            })
            .await;
        }
        assert_ne!(action.key, UiKey::Default(Star::Star));
        let root = folder().await?.root;
        let page = files::list(&ListFiles {
            root: root.clone(),
            limit: 100,
            ..ListFiles::default()
        })
        .await?;
        for entry in page.entries.into_iter().filter(|entry| !entry.folder) {
            let saved = files::save_as(&SaveFile {
                root: root.clone(),
                path: entry.path.clone(),
                name: "call.ogg".to_owned(),
                cause: delivery.id.clone(),
            })
            .await?;
            if !saved.saved {
                files::open_external(&OpenOutside {
                    root: root.clone(),
                    path: entry.path,
                    cause: delivery.id.clone(),
                })
                .await?;
            }
        }
        Ok(())
    }

    async fn http(delivery: Delivery, request: HttpRequest) -> Result<HttpResponse, Error> {
        let mime = request.header("content-type").map(str::to_owned);
        let body = serve::input(&delivery.id).await?;
        let blob = media::create(&NewBlob { name: None, mime }, body).await?;
        Ok(HttpResponse {
            status: 202,
            headers: vec![("location".to_owned(), format!("/{}", blob.blob))],
            body: blob.size.to_string(),
        })
    }

    async fn cli(delivery: Delivery, run: CliRun) -> Result<CliEnd, Error> {
        let account = run.args["account"][0].clone();
        let input = serve::input(&delivery.id).await?;
        let asked = String::from_utf8_lossy(&read_all(input, 1 << 20).await?).into_owned();
        let found = chats::lookup_phone(&LookupPhone {
            account: account.clone(),
            to: asked.clone(),
            ask: true,
        })
        .await?;
        let Some(chat) = found.chat else {
            return Ok(CliEnd {
                exit: 1,
                error: Some("There is no such number".into()),
            });
        };
        let contact = chats::contact(&GetContact {
            account: account.clone(),
            id: chat.clone(),
        })
        .await?;
        let all = chats::list(&ListChats {
            account: account.clone(),
            limit: 50,
            after: None,
        })
        .await?;
        let hits = messages::query(&QueryMessages {
            account: account.clone(),
            text: contact.saved_name,
            limit: 20,
            ..QueryMessages::default()
        })
        .await?;
        let left = manage::mark_read(&MarkRead {
            account,
            chat,
            receipts: false,
        })
        .await?;
        let answer = format!(
            "{} {} {}",
            all.chats.len(),
            hits.messages.len(),
            left.unread
        );
        serve::respond(&delivery.id, bytes(answer.into_bytes())).await?;
        let file = files::open(&OpenFile {
            root: None,
            path: asked,
        })
        .await?;
        let start = media::open(&OpenBlob {
            blob: file.blob,
            from: None,
            length: Some(4),
        })
        .await?;
        read_all(start, 4).await?;
        Ok(CliEnd::default())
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
        ("event:", draft::CALL_CHANGED),
        ("anchor:", draft::CALL_BAND),
        ("anchor:", draft::LISTENERS),
        ("anchor:", draft::CLI),
        ("component:", draft::AUDIO_PLAYER),
        ("option:settings.", draft::FOLDER),
        ("", option::FOLDER),
        ("", option::LENGTH),
        ("", option::CALL_OWNER),
        ("", option::CHAT),
        ("", option::HOOK_SENDER),
    ] {
        let name = format!("{kind}{literal}");
        assert!(NAMES.contains(&name.as_str()), "{name}");
    }
}
