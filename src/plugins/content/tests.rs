use serde_json::{Value, json};

use super::*;

/// As the archive stores it, by its own names.
fn stored(content: Value) -> Here {
    serde_json::from_value(content).unwrap()
}

fn media() -> Value {
    json!({"mime": "image/jpeg", "size": 10, "width": 3, "height": 4, "path": "C:/cache/secret-path.jpg"})
}

/// Every kind the archive has, and what a plugin reads.
fn every_kind() -> Vec<(Value, Value)> {
    let bare = json!({"mime": "", "size": 0, "width": null, "height": null});
    vec![
        (
            json!({"kind": "text", "text": "Hi", "preview": {"url": "https://a.example", "title": "A", "description": null}}),
            json!({"kind": "text", "text": "Hi"}),
        ),
        (
            json!({"kind": "interactive", "text": "Pick one", "card": null}),
            json!({"kind": "interactive", "text": "Pick one"}),
        ),
        (
            json!({"kind": "image", "caption": "At the beach", "media": media(), "motion": {"path": "C:/cache/clip.mp4"}}),
            json!({"kind": "image", "caption": "At the beach", "mime": "image/jpeg", "size": 10, "width": 3, "height": 4, "here": true}),
        ),
        (
            json!({"kind": "image", "caption": null, "media": bare}),
            json!({"kind": "image", "caption": null, "here": false}),
        ),
        (
            json!({"kind": "video", "caption": null, "media": bare, "seconds": 7, "gif": true, "note": true}),
            json!({"kind": "video", "caption": null, "seconds": 7, "here": false, "gif": true, "note": true}),
        ),
        (
            json!({"kind": "audio", "media": {"mime": "audio/ogg", "size": 9, "width": null, "height": null}, "seconds": 3, "voice_note": true, "waveform": [1, 2]}),
            json!({"kind": "audio", "voice": true, "seconds": 3, "mime": "audio/ogg", "size": 9, "here": false, "waveform": [1, 2]}),
        ),
        (
            json!({"kind": "document", "media": media(), "file_name": "a.pdf", "caption": "Read", "pages": 2}),
            json!({"kind": "document", "name": "a.pdf", "caption": "Read", "mime": "image/jpeg", "size": 10, "here": true}),
        ),
        (
            json!({"kind": "sticker", "media": media(), "animated": false}),
            json!({"kind": "sticker", "mime": "image/jpeg", "size": 10, "width": 3, "height": 4, "here": true}),
        ),
        (
            json!({"kind": "sticker_pack", "name": "Cats", "publisher": "P", "count": 3, "caption": "For you"}),
            json!({"kind": "sticker-pack", "name": "Cats", "caption": "For you"}),
        ),
        (
            json!({"kind": "location", "latitude": 1.5, "longitude": 2.5, "name": "Home", "address": null}),
            json!({"kind": "location", "latitude": 1.5, "longitude": 2.5, "name": "Home"}),
        ),
        (
            json!({"kind": "livelocation", "latitude": 1.5, "longitude": 2.5, "accuracy_m": 8, "ended": true}),
            json!({"kind": "live-location", "latitude": 1.5, "longitude": 2.5, "accuracy-m": 8, "ended": true}),
        ),
        (
            json!({"kind": "contact", "display_name": "Ada", "vcard": "BEGIN:VCARD"}),
            json!({"kind": "contact", "name": "Ada", "vcard": "BEGIN:VCARD"}),
        ),
        (
            json!({"kind": "poll", "question": "When?", "options": ["Now", "Later"]}),
            json!({"kind": "poll", "question": "When?", "options": ["Now", "Later"]}),
        ),
        (
            json!({"kind": "group_invitation", "name": "Family", "caption": "Join", "expires": 5}),
            json!({"kind": "group-invitation", "name": "Family", "caption": "Join"}),
        ),
        (
            json!({"kind": "call", "video": false, "status": "missed"}),
            json!({"kind": "call"}),
        ),
        (
            json!({"kind": "disappearing_timer", "seconds": 5}),
            json!({"kind": "disappearing-timer"}),
        ),
        (
            json!({"kind": "phoneonly", "view_once": false, "live_location": true}),
            json!({"kind": "phone-only", "live-location": true}),
        ),
        (json!({"kind": "revoked"}), json!({"kind": "revoked"})),
        (
            json!({"kind": "unsupported", "what": "event"}),
            json!({"kind": "unsupported"}),
        ),
    ]
}

#[test]
fn every_kind_is_told_whole_and_without_a_path() {
    for (here, told) in every_kind() {
        let here = stored(here);
        let made = content(&here);
        // `Unsupported` is what a reader makes of a kind it does not know, so
        // it is written by its own name too.
        let written = serde_json::to_value(&made).unwrap();
        assert_eq!(written, told);
        assert_eq!(kind(&here), told["kind"]);
        assert_eq!(kind_told(&made), told["kind"]);
        assert_eq!(text(&here), text_told(&made));
        assert!(!written.to_string().contains("cache"));
        assert_eq!(serde_json::from_value::<Content>(written).unwrap(), made);
    }
}

#[test]
fn a_message_says_everything_the_window_knows() {
    let row = model::Message {
        id: "m".into(),
        chat: "g@g.us".into(),
        sender: "1@s.whatsapp.net".into(),
        sender_name: Some("ada".into()),
        from_me: false,
        timestamp: 1_795_000_000,
        history_order: None,
        content: stored(json!({"kind": "image", "caption": "At the beach", "media": media()})),
        status: model::Delivery::Read,
        delivered_at: None,
        read_at: None,
        quoted: Some(model::Quoted {
            chat: None,
            id: "q".into(),
            sender: "2@s.whatsapp.net".into(),
            sender_name: None,
            summary: "See you".into(),
            labelled: None,
            mentions: Vec::new(),
        }),
        reactions: Vec::new(),
        edited: true,
        mentions: vec![model::MentionRef {
            user: "3".into(),
            id: "3@s.whatsapp.net".into(),
        }],
        forwarded: true,
        thumbnail: Some(vec![1]),
    };
    let name = |id: &str, own: Option<&str>| match own {
        Some(own) => format!("~{own}"),
        None => id.split('@').next().unwrap().to_owned(),
    };
    let told = serde_json::to_value(message(&row, "1", true, name)).unwrap();
    assert_eq!(
        told,
        json!({
            "ref": {"account": "1", "chat": "g@g.us", "id": "m"},
            "content": {"kind": "image", "caption": "At the beach", "mime": "image/jpeg", "size": 10, "width": 3, "height": 4, "here": true},
            "from-me": false, "sender": "1@s.whatsapp.net", "at": 1_795_000_000_000_i64,
            "sender-name": "~ada", "mentions": ["3@s.whatsapp.net"], "view-once": true,
            "edited": true, "forwarded": true, "status": "read",
            "quoted": {"id": "q", "sender": "2@s.whatsapp.net", "sender-name": "2", "summary": "See you"},
            "summary": "Photo: At the beach"
        })
    );
    let once = model::Message {
        content: stored(json!({"kind": "phoneonly", "view_once": true})),
        ..row
    };
    assert!(message(&once, "1", false, name).details.view_once);
}
