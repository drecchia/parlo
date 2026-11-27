use serde_json::json;

use super::*;
use crate::{Event, Found, Hook, Menu, MessageStored, Op, Page, Query, Stage, Tree, UiKey, draft};

fn read<T: serde::de::DeserializeOwned>(value: &Value) -> T {
    T::deserialize(value).unwrap_or_else(|error| panic!("{error}: {value}"))
}

/// Reads it and writes it again with nothing lost.
fn same<T: serde::de::DeserializeOwned + Serialize>(value: Value) -> T {
    let it: T = read(&value);
    assert_eq!(serde_json::to_value(&it).unwrap(), value);
    it
}

fn message() -> Value {
    json!({
        "ref": {"account": "1", "chat": "c", "id": "m"}, "at": 1_795_000_000_000_i64,
        "sender": "ada", "sender-name": "Ada", "from-me": false,
        "content": {"kind": "text", "text": "Hi"}, "mentions": ["bea"], "view-once": true,
        "edited": false, "forwarded": false, "status": "none",
        "quoted": {"id": "q", "sender": "bea", "sender-name": "Bea", "summary": "See you"},
        "summary": "Hi"
    })
}

#[test]
fn a_message_is_the_same_wherever_it_comes_from() {
    let Found::Message(asked) = same(json!({"message": message()})) else {
        panic!("a message")
    };
    let mut stored = message();
    stored["event"] = json!("message.stored");
    stored["is-new"] = json!(true);
    stored["live"] = json!(true);
    stored["unread"] = json!(true);
    let Event::MessageStored(stored) = same(stored) else {
        panic!("a known event")
    };
    assert_eq!(stored.details, asked.details);
    assert!(asked.details.view_once && stored.unread);
    // A host that does not have the option yet.
    let old: MessageStored = read(&json!({
        "ref": {"account": "1", "chat": "c", "id": "m"}, "content": {"kind": "sticker"},
        "sender": "ada", "from-me": false, "is-new": true, "live": true
    }));
    assert_eq!(old.details, Details::default());
}

#[test]
fn every_kind_of_content_is_known() {
    for kind in [
        json!({"kind": "image", "caption": null, "mime": "image/png", "size": 3, "width": 1, "height": 2, "here": true}),
        json!({"kind": "video", "caption": "a", "seconds": 3, "here": false, "gif": true, "note": false}),
        json!({"kind": "audio", "voice": true, "seconds": 3, "mime": null, "here": true, "waveform": [1, 2]}),
        json!({"kind": "document", "name": "a", "caption": null, "mime": null, "size": 1, "here": false}),
        json!({"kind": "sticker", "mime": "image/webp", "here": false}),
        json!({"kind": "sticker-pack", "name": "a"}),
        json!({"kind": "location", "latitude": -23.5, "longitude": 1.0, "address": "b"}),
        json!({"kind": "live-location", "latitude": 1.5, "longitude": 1.0, "accuracy-m": 12, "ended": true}),
        json!({"kind": "contact", "name": "a", "vcard": "b"}),
        json!({"kind": "poll", "question": "a", "options": ["b"]}),
        json!({"kind": "group-invitation", "name": "a"}),
        json!({"kind": "call"}),
        json!({"kind": "disappearing-timer"}),
        json!({"kind": "phone-only", "live-location": true}),
        json!({"kind": "revoked"}),
    ] {
        assert_ne!(same::<Content>(kind), Content::Unsupported);
    }
}

#[test]
fn a_copied_line_is_put_together_as_ctrl_c_does() {
    let mut copied: Copied = same(json!({
        "header": "[22:41] Ada: ", "quote": "(replying to Bea: \"when?\")", "marker": "[photo]",
        "body": "at the beach", "reactions": " (❤️ Bea)"
    }));
    assert_eq!(
        copied.line(),
        "[22:41] Ada: (replying to Bea: \"when?\") [photo] at the beach (❤️ Bea)"
    );
    copied.body.clear();
    copied.quote = None;
    assert_eq!(copied.line(), "[22:41] Ada: [photo] (❤️ Bea)");
}

#[test]
fn each_tree_is_read_as_what_its_anchor_takes() {
    let mentions = json!({"trigger": "@", "section": "Tools", "note": "In private",
        "items": [], "line": "x"});
    assert!(matches!(same(mentions), Tree::Mentions(_)));
    assert!(matches!(
        same(json!({"items": []})),
        Tree::Menu(Menu { .. })
    ));
    let text = json!({"type": "Text", "markup": "a", "icon": "eye", "tip": "b"});
    assert!(matches!(same(text), Tree::Band(Node::Text { .. })));
    let badge = json!({"icon": "eye", "tip": "b"});
    assert!(matches!(same(badge), Tree::Badge(_)));
    let rows = json!({"rows": [{"id": "account:2", "account": "2",
        "accepts": {"kinds": ["text"], "view-once": false}, "else": "No"}]});
    let Tree::Destinations(rows) = same(rows) else {
        panic!("rows")
    };
    assert_eq!(rows.rows[0].otherwise, Some("No".into()));
}

#[test]
fn a_row_of_the_timeline_is_not_read_as_its_chat() {
    let key: UiKey = same(json!({"account": "1", "chat": "c", "item": "q1"}));
    assert!(matches!(key, UiKey::Item(_)));
}

#[test]
fn a_deleted_messages_files_go_to_its_record() {
    let event = json!({"event": draft::MESSAGE_REVOKED, "seq": 4182, "at": 1, "from-me": false,
        "ref": {"account": "1", "chat": "c", "id": "m"},
        "previous": {"kind": "image", "caption": "a", "here": true},
        "blobs": {"file": "b_12", "thumbnail": "b_13"}});
    let Event::MessageRevoked(gone) = same(event) else {
        panic!("a known event")
    };
    let preview = Node::MessagePreview {
        content: gone.previous,
        blobs: gone.blobs.clone(),
        caption: true,
    };
    let preview = serde_json::to_value(preview).unwrap();
    assert_eq!(preview["type"], draft::MESSAGE_PREVIEW);
    assert_eq!(preview["content"]["caption"], "a");
    let mut record = Record::new(
        RecordRef::new(Owner::Message(gone.message), "v/1"),
        json!(1),
    );
    record.if_absent = true;
    record.blobs = gone.blobs.into();
    let op = serde_json::to_value(Op::Put(record)).unwrap();
    assert_eq!(op["if-absent"], true);
    assert_eq!(op["blobs"], json!({"file": "b_12", "thumbnail": "b_13"}));
}

#[test]
fn a_record_that_was_first_comes_with_the_error() {
    let mut error = Error::new(code::EXISTS, "there is one");
    error.detail = Some(json!({"op": 1, "record": {"owner": "none", "key": "k", "value": 2}}));
    let first = Existing::of(&error).unwrap();
    assert_eq!((first.op, first.record.value), (1, json!(2)));
    error.code = code::GONE.to_owned();
    assert_eq!(Existing::of(&error), None);
}

#[test]
fn a_shared_record_names_its_writer() {
    let asked = Query {
        shared: Some("parlo.transcript".to_owned()),
        ..Query::default()
    };
    assert_eq!(
        serde_json::to_value(asked).unwrap(),
        json!({"type": "parlo.transcript", "prefix": ""})
    );
    let page: SharedPage = same(json!({"records": [{
        "owner": {"account": "1", "chat": "c", "id": "m"}, "key": "transcript",
        "value": {"text": "At ten.", "language": "en"}, "share": "parlo.transcript",
        "state": "read", "writer": "parlo.transcription", "active": true, "at": 5
    }]}));
    assert_eq!(page.records[0].writer, "parlo.transcription");
    // What does not know of sharing still reads the records.
    let plain: Page = read(&serde_json::to_value(page).unwrap());
    let words: SharedTranscript = read(&plain.records[0].value);
    assert_eq!(words.text, "At ten.");
}

#[test]
fn a_send_and_its_ticket_keep_their_shape() {
    let send: SendRequest = same(json!({
        "chat": {"account": "2", "chat": "c"},
        "parts": [
            {"kind": "text", "text": "Hi"},
            {"kind": "image", "blob": "b_4", "caption": "The menu",
             "of": {"account": "1", "chat": "d", "id": "m"}}
        ],
        "client-token": "d_9/0", "cause": "d_9", "reply-to": "3EB0A1", "retry": false,
        "if-parked": "fail", "band": {"type": "Text", "markup": "a"}
    }));
    assert!(send.parts[1].of.is_some());
    let ticket: SendTicket = same(json!({
        "ticket": "t_81", "client-token": "d_9/0", "chat": {"account": "2", "chat": "c"},
        "state": "ended", "created-at": 1, "updated-at": 2, "attempts": 2,
        "parts": [
            {"state": "sent", "message": {"account": "2", "chat": "c", "id": "n"}},
            {"state": "cancelled", "by": "user"}
        ],
        "pace": {"phase": "waiting-limits", "blocked-by": "quota-hour", "send-at": 3,
            "rest": {"kind": "sleep", "until": 4}, "prep-started-at": 1, "prepared-at": 2,
            "read-words": 42, "read-messages": 3, "capped": false, "no-history": false,
            "components-ms": {"read": 12580}}
    }));
    assert_eq!(ticket.state, TicketState::Ended);
    assert_eq!(ticket.pace.unwrap().preparation.unwrap().read_words, 42);
    let waiting: Pace = same(json!({"phase": "waiting-turn"}));
    assert_eq!((waiting.preparation, waiting.unpaced), (None, false));
    // All that is left of one that was not paced, once it ended.
    let ended: Pace = same(json!({"unpaced": true}));
    assert!(ended.unpaced && ended.phase.is_none());
}

/// Sending again what may have left is the one mistake that cannot be undone.
#[test]
fn a_state_that_is_not_known_may_have_left() {
    let part: PartStatus = read(&json!({"state": "teleported"}));
    assert_eq!(part.state, PartState::Unknown);
}

#[test]
fn requests_that_leave_keep_their_shape() {
    let fetch: Fetch = same(json!({
        "url": {"setting": "tools", "item": "i_3f", "field": "url"}, "method": "POST",
        "headers": {"accept": "application/json"},
        "body": {"form": [
            {"name": "text", "text": "a"},
            {"name": "file", "blob": "b_4", "file-name": "1.jpg", "mime": "image/jpeg"}
        ]},
        "timeout-ms": 300_000, "max-bytes": 65537, "cause": "d_9"
    }));
    let Some(Body::Form { form }) = fetch.body else {
        panic!("a form")
    };
    assert!(matches!(form[1], FormField::File { .. }));
    let run: Run = same(json!({"command": "orca",
        "args": ["send", "--body-file", {"file": "the text"}], "timeout-ms": 1, "max-output": 2}));
    assert!(matches!(run.args[2], Argument::File { .. }));
}

#[test]
fn what_an_intercept_answers_keeps_its_shape() {
    let stop: Interception = same(json!({"verdict": "stop", "restore": "none"}));
    assert_eq!(
        stop,
        Interception::Stop {
            restore: RestoreText::None,
            reason: None
        }
    );
    // Left out, what was typed is never lost.
    assert_eq!(
        read::<Interception>(&json!({"verdict": "stop"})),
        Interception::Stop {
            restore: RestoreText::Original,
            reason: None
        }
    );
    let hook: Hook = read(&json!({"stage": "intercept", "ticket": "t",
        "chat": {"account": "1", "chat": "c"}, "kind": "text", "text": "@CRM hi"}));
    assert_eq!(hook.stage, Stage::Intercept);
}

#[test]
fn an_items_fields_stand_beside_its_id() {
    #[derive(Debug, Deserialize)]
    struct Tool {
        name: String,
        url: Secret,
    }
    let tools: Vec<Item<Tool>> =
        read(&json!([{"id": "i_3f", "name": "CRM", "url": {"secret": "set"}}]));
    assert_eq!((&*tools[0].id, &*tools[0].fields.name), ("i_3f", "CRM"));
    assert_eq!(tools[0].fields.url.secret, SecretState::Set);
    let ticked: Choices = read(&json!({"i_3f": {"since": 7}}));
    assert_eq!(ticked["i_3f"].since, 7);
}

#[test]
fn the_draft_names_are_those_of_the_json() {
    let account = json!({"account": "1", "change": "state", "state": "connected"});
    let entry = json!({"seq": 1, "at": 1, "ref": {"account": "1", "chat": "c", "id": "m"},
        "from-me": true, "previous": {"kind": "call"}, "current": {"kind": "call"}});
    let ticket = json!({"ticket": {"ticket": "t", "client-token": "k", "state": "queued",
        "chat": {"account": "1", "chat": "c"}, "created-at": 1, "updated-at": 1, "parts": []}});
    for (name, mut event) in [
        (draft::APP_STARTED, account.clone()),
        (draft::ACCOUNT_CHANGED, account),
        (draft::MESSAGE_EDITED, entry.clone()),
        (draft::MESSAGE_REVOKED, entry),
        (draft::TICKET_CHANGED, ticket),
    ] {
        event["event"] = json!(name);
        assert_ne!(read::<Event>(&event), Event::Unsupported, "{name}");
        assert_eq!(
            serde_json::to_value(read::<Event>(&event)).unwrap()["event"],
            name
        );
    }
    let list = json!({"type": draft::LIST, "items": [], "empty": "None"});
    assert!(matches!(same(list), Node::List { .. }));
}
