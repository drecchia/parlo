//! Writes the sound of a call to a file as it comes, and says beside it how
//! much there was. Parlo's tests have this package as a fixture: it passes
//! bytes both ways, and tries what it must not get.

use parlo_plugin::types::{
    CallAudio, CallChanged, CallPhase, CallRef, CreateFile, Error, Event, Folder, Frames, Keep,
    ListFiles, NewBlob, Node, OpenBlob, OpenFile, OpenOutside, Op, Owner, PauseCall, Record,
    RecordRef, SaveFile, SetSetting, SetTree, SettingRef, Side, Sound, Span, Tone, Tree, UiAction,
    UiKey, WriteFile, code, draft,
};
use parlo_plugin::{Delivery, Plugin, calls, files, media, store, ui};
use serde_json::json;

struct Ears;
parlo_plugin::export!(Ears);

impl Plugin for Ears {
    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        let Event::CallChanged(call) = event else {
            return Ok(());
        };
        let Some(at) = call.at() else {
            return Ok(());
        };
        match call.phase {
            CallPhase::Active => {
                note(&at, "audio", json!(call.audio)).await?;
                if call.audio {
                    screen(&at, false).await?;
                    parlo_plugin::spawn(async move {
                        if let Err(error) = listen(&call, &at).await {
                            let _ = note(&at, "failed", json!(error.code)).await;
                        }
                    });
                }
                Ok(())
            }
            _ => note(&at, "ended", json!(call.outcome)).await,
        }
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        let UiKey::Call(at) = action.key else {
            return Ok(());
        };
        let root = root().await?.root;
        let path = raw(&at);
        match action.action.as_str() {
            "pause" | "resume" => {
                let paused = action.action == "pause";
                calls::pause(&PauseCall {
                    account: at.account.clone(),
                    call: at.call.clone(),
                    paused,
                })
                .await?;
                screen(&at, paused).await
            }
            "save" => {
                let saved = files::save_as(&SaveFile {
                    root,
                    path,
                    name: "call.raw".to_owned(),
                    cause: delivery.id,
                })
                .await?;
                note(&at, "saved", json!(saved.saved)).await
            }
            "open" => {
                files::open_external(&OpenOutside {
                    root,
                    path,
                    cause: delivery.id,
                })
                .await
            }
            // What must not work, and how it was refused.
            "try" => {
                let refused = |answer: Result<(), Error>| match answer {
                    Ok(()) => "done".to_owned(),
                    Err(error) => error.code,
                };
                let outside = OpenFile {
                    root: Some(root.clone()),
                    path: "../plugins/plugins.json".to_owned(),
                };
                let whole = OpenFile {
                    root: None,
                    path: "/etc/hosts".to_owned(),
                };
                let again = CreateFile { root, path };
                let over = parlo_plugin::bytes(b"over it".to_vec());
                let on = SetSetting {
                    key: "listen".to_owned(),
                    chat: None,
                    value: json!(true),
                    cause: Some(delivery.id),
                };
                let tried = json!({
                    "out": refused(files::open(&outside).await.map(drop)),
                    "whole": refused(files::open(&whole).await.map(drop)),
                    "again": refused(files::create(&again, over).await.map(drop)),
                    "on": refused(store::set_setting(&on).await),
                });
                note(&at, "tried", tried).await
            }
            _ => Ok(()),
        }
    }
}

async fn root() -> Result<Folder, Error> {
    let setting = SettingRef {
        key: "folder".to_owned(),
        chat: None,
    };
    let folders: Option<Vec<Folder>> = store::setting(&setting).await?;
    let mut folders = folders.unwrap_or_default().into_iter();
    folders
        .find(|folder| folder.writable)
        .ok_or_else(|| Error::new(code::NOT_FOUND, "no folder"))
}

fn raw(at: &CallRef) -> String {
    format!("calls/{}.raw", at.call)
}

async fn listen(call: &CallChanged, at: &CallRef) -> Result<(), Error> {
    let mut sound = calls::audio(&CallAudio {
        account: at.account.clone(),
        call: call.call.clone(),
    })
    .await?;
    let root = root().await?.root;
    let (mut writer, body) = parlo_plugin::stream();
    let counting = async {
        let mut frames = Frames::default();
        let (mut samples, mut pauses) = ([0_usize; 2], 0);
        while let Some(piece) = parlo_plugin::read_some(&mut sound, 64 << 10).await {
            frames.push(&piece);
            for frame in frames.by_ref() {
                samples[(frame.side == Side::Theirs) as usize] += frame.samples.len();
                pauses += usize::from(frame.after_pause);
            }
            if !writer.write_all(piece).await.is_empty() {
                break;
            }
        }
        drop(writer);
        (samples, pauses)
    };
    let create = CreateFile {
        root: root.clone(),
        path: raw(at),
    };
    let (written, (samples, pauses)) = join(files::create(&create, body), counting).await;
    let size = written?.size;
    let rate = parlo_plugin::types::Frame::RATE as usize;
    let [ours, theirs] = samples.map(|samples| samples / rate);
    let text = format!("ours {ours} s, theirs {theirs} s, pauses {pauses}");
    files::write_atomic(&WriteFile {
        root: root.clone(),
        path: format!("calls/{}.txt", at.call),
        text: text.clone(),
    })
    .await?;
    // Through a blob and back, a piece from the middle.
    let made = media::create(
        &NewBlob {
            name: Some("heard.txt".to_owned()),
            mime: Some("text/plain".to_owned()),
        },
        parlo_plugin::bytes(text.clone().into_bytes()),
    )
    .await?;
    let piece = media::open(&OpenBlob {
        blob: made.blob.clone(),
        from: Some(5),
        length: Some(4),
    })
    .await?;
    let piece = parlo_plugin::read_all(piece, 100).await?;
    let listed = files::list(&ListFiles {
        root: root.clone(),
        path: Some("calls".to_owned()),
        after: None,
        limit: 10,
    })
    .await?;
    let kept = json!({
        "size": size,
        "piece": String::from_utf8_lossy(&piece),
        "files": listed.entries.iter().map(|entry| &entry.path).collect::<Vec<_>>(),
    });
    note(at, "kept", kept).await?;
    let children = vec![
        words(&text),
        Node::AudioPlayer {
            sources: vec![Sound::File {
                root,
                path: raw(at),
            }],
            seconds: Some(ours.max(theirs) as u64),
        },
        Node::button("Save a copy".into(), "save", Tone::Neutral),
        Node::button("Open".into(), "open", Tone::Neutral),
        Node::button("Try".into(), "try", Tone::Neutral),
    ];
    show("message-band", at, children, Keep::Stored).await
}

/// Both at once: the one reads what the other writes.
async fn join<A, B>(one: impl Future<Output = A>, other: impl Future<Output = B>) -> (A, B) {
    use std::pin::pin;
    use std::task::Poll;
    let (mut one, mut other) = (pin!(one), pin!(other));
    let (mut a, mut b) = (None, None);
    std::future::poll_fn(move |cx| {
        if a.is_none()
            && let Poll::Ready(done) = one.as_mut().poll(cx)
        {
            a = Some(done);
        }
        if b.is_none()
            && let Poll::Ready(done) = other.as_mut().poll(cx)
        {
            b = Some(done);
        }
        match (a.take(), b.take()) {
            (Some(a), Some(b)) => Poll::Ready((a, b)),
            (left, right) => {
                (a, b) = (left, right);
                Poll::Pending
            }
        }
    })
    .await
}

fn words(text: &str) -> Node {
    Node::text(vec![Span {
        text: text.into(),
        tone: Tone::Neutral,
        strong: false,
        background: None,
        strike: false,
    }])
}

async fn screen(at: &CallRef, paused: bool) -> Result<(), Error> {
    let children = match paused {
        true => vec![
            words("Paused"),
            Node::button("Resume".into(), "resume", Tone::Neutral),
        ],
        false => vec![
            words("Listening"),
            Node::button("Pause".into(), "pause", Tone::Neutral),
        ],
    };
    show(draft::CALL_BAND, at, children, Keep::Session).await
}

async fn show(anchor: &str, at: &CallRef, children: Vec<Node>, keep: Keep) -> Result<(), Error> {
    ui::set(&SetTree {
        anchor: anchor.to_owned(),
        key: UiKey::Call(at.clone()),
        tree: Some(Tree::Band(Node::Stack {
            row: false,
            children,
            align: None,
        })),
        keep,
        at: None,
    })
    .await
}

async fn note(at: &CallRef, key: &str, value: serde_json::Value) -> Result<(), Error> {
    store::batch(vec![Op::Put(Record {
        at: RecordRef {
            account: Some(at.account.clone()),
            owner: Owner::Call(at.clone()),
            key: key.to_owned(),
        },
        value,
        if_absent: false,
        if_present: false,
        blobs: Default::default(),
        share: None,
        state: None,
        source: None,
    })])
    .await
}
