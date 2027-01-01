use serde_json::{Value, json};

use super::*;
use crate::{Arg, Content, Event, Hook, Node, Op, Owner, UiKey, draft};

/// Reads it and writes it again with nothing lost.
fn same<T: serde::de::DeserializeOwned + Serialize>(value: Value) -> T {
    let it: T =
        serde_json::from_value(value.clone()).unwrap_or_else(|error| panic!("{error}: {value}"));
    assert_eq!(serde_json::to_value(&it).unwrap(), value);
    it
}

fn call() -> Value {
    json!({"account": "1", "chat": "c", "call": "9F31"})
}

#[test]
fn a_call_is_not_read_as_its_chat() {
    assert!(matches!(same(call()), UiKey::Call(_)));
    let put = json!({"op": "put", "owner": call(), "key": "transcript", "value": 1});
    let Op::Put(record) = same(put) else {
        panic!("a put")
    };
    assert!(matches!(record.at.owner, Owner::Call(_)));
}

#[test]
fn a_call_that_changed_names_whom_its_records_belong_to() {
    let event = json!({"event": draft::CALL_CHANGED, "call": "9F31",
        "chat": {"account": "1", "chat": "c"}, "phase": "active", "began-at": 1_795_000_000_000_i64,
        "from-me": true, "video": false, "group": false, "link": false, "audio": true});
    let Event::CallChanged(mut active) = same(event) else {
        panic!("a known event")
    };
    assert_eq!(serde_json::to_value(active.at()).unwrap(), call());
    active.chat = None;
    assert_eq!(active.at(), None);
    let ended: CallChanged = same(json!({"call": "9F31", "chat": null, "phase": "ended",
        "outcome": "connection-lost", "began-at": 1, "from-me": false, "video": false,
        "group": false, "link": true, "audio": false}));
    assert_eq!(ended.outcome, Some(CallOutcome::ConnectionLost));
    let later: CallPhase = serde_json::from_value(json!("ringing")).unwrap();
    assert_eq!(later, CallPhase::Unsupported);
}

fn frame(side: Side, number: u32) -> Frame {
    Frame {
        side,
        after_pause: number == 1,
        number,
        ended_us: 60_000 * u64::from(number),
        samples: vec![-2, i16::MAX, number as i16],
    }
}

#[test]
fn frames_are_found_however_the_stream_is_cut() {
    let sent = [frame(Side::Ours, 0), frame(Side::Theirs, 1)];
    let mut bytes = Vec::new();
    sent.iter().for_each(|frame| frame.write(&mut bytes));
    assert_eq!(bytes.len(), 2 * (Frame::HEADER + 6));
    // The layout is the contract with guests in other languages.
    assert_eq!(bytes[..4], [20, 0, 0, 0]);
    let second = &bytes[Frame::HEADER + 6..];
    assert_eq!(second[..8], [20, 0, 1, 1, 1, 0, 0, 0]);
    assert_eq!(second[8..16], 60_000_u64.to_le_bytes());
    assert_eq!(second[16..22], [3, 0, 0, 0, 0xfe, 0xff]);
    for cut in [1, 7, 21, bytes.len()] {
        let mut frames = Frames::default();
        let mut found = Vec::new();
        for piece in bytes.chunks(cut) {
            frames.push(piece);
            found.extend(frames.by_ref());
        }
        assert_eq!(found, sent, "cut each {cut}");
    }
}

#[test]
fn a_longer_header_is_skipped() {
    let mut bytes = Vec::new();
    frame(Side::Ours, 3).write(&mut bytes);
    bytes[0] = 24;
    bytes.splice(20..20, [9, 9, 9, 9]);
    let mut frames = Frames::default();
    frames.push(&bytes);
    assert_eq!(frames.next(), Some(frame(Side::Ours, 3)));
    assert_eq!(frames.next(), None);
}

#[test]
fn files_keep_their_shape() {
    let _: Vec<Folder> = same(json!([{"root": "r_2", "name": "Parlo calls", "writable": true}]));
    let _: ListFiles = same(json!({"root": "r_2", "path": "2026", "after": "x", "limit": 100}));
    let _: FileList = same(json!({"entries": [
        {"path": "2026/a.ogg", "folder": false, "size": 3, "modified-at": 5}]}));
    let whole: OpenFile = same(json!({"path": "/home/ada/menu.pdf"}));
    assert_eq!(whole.root, None);
    let _: OpenedFile = same(json!({"blob": "b_1", "size": 3, "mime": "audio/ogg", "name": "a"}));
    let _: SaveFile = same(json!({"root": "r", "path": "a", "name": "b", "cause": "d_1"}));
    let _: NewBlob = same(json!({"name": "a", "mime": "image/png"}));
    let _: OpenBlob = same(json!({"blob": "b_1", "from": 44, "length": 10}));
}

#[test]
fn a_player_takes_files_and_blobs() {
    let player = json!({"type": draft::AUDIO_PLAYER, "seconds": 65,
        "sources": [{"root": "r_2", "path": "a.ogg"}, {"blob": "b_1"}]});
    let Node::AudioPlayer { sources, .. } = same(player) else {
        panic!("a player")
    };
    assert!(matches!(sources[0], Sound::File { .. }));
    assert!(matches!(sources[1], Sound::Blob { .. }));
}

#[test]
fn a_length_in_a_label_is_not_read_as_something_else() {
    assert_eq!(
        same::<Arg>(json!({"seconds": 65})),
        Arg::Length { seconds: 65 }
    );
}

#[test]
fn chats_and_messages_keep_their_shape() {
    let page: ChatPage = same(json!({"after": "7", "chats": [{
        "chat": {"account": "1", "chat": "c"}, "kind": "direct", "name": "Ada", "archived": false,
        "pinned": false, "muted": false, "unread": 3, "last-at": 5, "last-summary": "Photo",
        "can-write": true}]}));
    assert_eq!(page.chats[0].unread, 3);
    // `chats.get` of a host that has no step H.
    let old: Chat = serde_json::from_value(
        json!({"chat": {"account": "1", "chat": "c"}, "kind": "group", "name": "a"}),
    )
    .unwrap();
    assert_eq!(old.last_at, None);
    let _: Contact = same(json!({"id": "c", "saved-name": "Ada", "profile-name": "ada"}));
    let _: LookupPhone = same(json!({"account": "1", "to": "5511999990000", "ask": false}));
    let gone: LookedUp = same(json!({"chat": null, "on-whatsapp": false}));
    assert_eq!(gone.on_whatsapp, Some(false));
    let _: QueryMessages = same(json!({"account": "1", "chat": "c", "text": "menu",
        "kinds": ["image"], "since": 1, "until": 2, "limit": 20, "after": "x"}));
    let page: MessagePage = serde_json::from_value(json!({"messages": [{
        "ref": {"account": "1", "chat": "c", "id": "m"}, "from-me": false,
        "content": {"kind": "text", "text": "Hi"}}]}))
    .unwrap();
    assert!(matches!(page.messages[0].content, Content::Text { .. }));
    let _: MarkRead = same(json!({"account": "1", "chat": "c", "receipts": true}));
}

#[test]
fn requests_from_outside_keep_their_shape() {
    let request: HttpRequest = same(json!({"listener": "api", "method": "POST",
        "path": "/v1/messages", "query": "account=1",
        "headers": [["content-type", "text/plain"], ["idempotency-key", "k"]]}));
    assert_eq!(request.header("idempotency-key"), Some("k"));
    assert_eq!(request.header("authorization"), None);
    let _: HttpResponse =
        same(json!({"status": 202, "headers": [["location", "/v1/jobs/1"]], "body": "{}"}));
    let run: CliRun = same(json!({"entry": "mcp", "args": {"account": ["2", "3"]}}));
    assert_eq!(run.args["account"], ["2", "3"]);
    let _: CliEnd = same(json!({"exit": 1, "error": "No such account"}));
    let _: Serve = same(json!({"cause": "d_70"}));
}

#[test]
fn a_hook_tells_what_a_plugin_sends_from_what_the_user_wrote() {
    let mine = json!({"stage": "guard", "ticket": "t", "chat": {"account": "1", "chat": "c"},
        "kind": "text", "text": "oi", "mentions": []});
    let older = same::<Hook>(mine.clone());
    assert_eq!((older.sender, older.created_at), (None, None));
    let mut timed = mine.clone();
    timed["created-at"] = 1_795_000_000_000_i64.into();
    assert_eq!(same::<Hook>(timed).created_at, Some(1_795_000_000_000));
    for confirmed in [false, true] {
        let mut made = mine.clone();
        made["sender"] = json!({ "confirmed": confirmed });
        assert_eq!(same::<Hook>(made).sender, Some(HookSender { confirmed }));
    }
}
