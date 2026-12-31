use super::text::missed_text;
use super::*;
use parlo_plugin_types::SendTicket;
use serde_json::{Value, json};

fn content(value: Value) -> Content {
    serde_json::from_value(value).unwrap()
}

fn media(value: Value) -> MediaResend {
    match resend_of(&content(value)) {
        Ok(Resend::Media(media)) => media,
        other => panic!("media is sent anew: {other:?}"),
    }
}

#[test]
fn text_and_location_are_sent_anew() {
    assert_eq!(
        resend_of(&content(json!({"kind": "text", "text": "hello"}))),
        Ok(Resend::Text {
            text: "hello".into()
        })
    );
    assert_eq!(
        resend_of(&content(json!({
            "kind": "location", "latitude": -23.5, "longitude": -46.6,
            "name": "Office", "address": " "
        }))),
        Ok(Resend::Location {
            latitude: -23.5,
            longitude: -46.6,
            name: Some("Office".into()),
            address: None,
        })
    );
    assert_eq!(
        resend_of(&content(json!({"kind": "text", "text": "  "}))),
        Err(Unsupported::Other)
    );
}

#[test]
fn media_keeps_caption_type_and_name() {
    let file: Local = serde_json::from_value(json!({"blob": "b", "mime": "of/file"})).unwrap();
    let image = media(json!({"kind": "image", "caption": "look", "mime": "image/png"}));
    assert_eq!(
        json!(image.part(&file)),
        json!({"kind": "image", "blob": "b", "caption": "look", "mime": "image/png"})
    );
    let document = json!({"kind": "document", "name": "tax return.pdf", "mime": "application/pdf"});
    assert_eq!(
        json!(media(document).part(&file)),
        json!({"kind": "document", "blob": "b", "name": "tax return.pdf",
            "mime": "application/pdf"})
    );
    let unnamed = media(json!({"kind": "document", "name": " ", "caption": "\n"}));
    assert_eq!(
        json!(unnamed.part(&file)),
        json!({"kind": "document", "blob": "b", "name": "file", "mime": "of/file"})
    );
    let voice = json!({"kind": "audio", "voice": true, "seconds": 3, "waveform": [1, 2, 3]});
    assert_eq!(
        json!(media(voice).part(&file)),
        json!({"kind": "audio", "blob": "b", "voice": true, "seconds": 3, "waveform": [1, 2, 3],
            "mime": "of/file"})
    );
    // A round video goes as an ordinary one.
    let gif = media(json!({"kind": "video", "gif": true, "note": true}));
    assert_eq!(
        json!(gif.part(&file)),
        json!({"kind": "video", "blob": "b", "gif": true, "mime": "of/file"})
    );
}

#[test]
fn kinds_without_a_copy_are_named() {
    let place = json!({"kind": "live-location", "latitude": 1.0, "longitude": 2.0});
    for (value, kind) in [
        (json!({"kind": "poll"}), Unsupported::Poll),
        (json!({"kind": "sticker"}), Unsupported::Sticker),
        (json!({"kind": "sticker-pack"}), Unsupported::Sticker),
        (json!({"kind": "phone-only"}), Unsupported::ViewOnce),
        (
            json!({"kind": "phone-only", "live-location": true}),
            Unsupported::LiveLocation,
        ),
        (place, Unsupported::LiveLocation),
        (json!({"kind": "contact"}), Unsupported::Contact),
        (
            json!({"kind": "interactive", "text": "Pick one"}),
            Unsupported::Interactive,
        ),
        (json!({"kind": "revoked"}), Unsupported::Other),
        (json!({"kind": "call"}), Unsupported::Other),
        (json!({"kind": "group-invitation"}), Unsupported::Other),
        // A kind added after this plugin was built.
        (json!({"kind": "hologram"}), Unsupported::Other),
    ] {
        assert_eq!(resend_of(&content(value.clone())), Err(kind), "{value}");
    }
    let own: Message = serde_json::from_value(json!({
        "ref": {"account": "1", "chat": "c", "id": "m"}, "from-me": true,
        "view-once": true, "content": {"kind": "image"}
    }))
    .unwrap();
    assert_eq!(cross_forward_item(Some(&own)), Err(Unsupported::ViewOnce));
    assert_eq!(cross_forward_item(None), Err(Unsupported::Missing));
    assert_eq!(
        blockers([Unsupported::Poll, Unsupported::Sticker, Unsupported::Poll]),
        vec![Unsupported::Poll, Unsupported::Sticker]
    );
}

/// The dialog refuses what the plugin would refuse, and nothing else.
#[test]
fn what_a_row_accepts_is_what_has_a_copy() {
    for kind in [
        "text",
        "image",
        "video",
        "audio",
        "document",
        "location",
        "sticker",
        "interactive",
        "sticker-pack",
        "live-location",
        "contact",
        "poll",
        "group-invitation",
        "call",
        "disappearing-timer",
        "phone-only",
        "revoked",
        "unsupported",
    ] {
        let some = json!({"kind": kind, "text": "t", "latitude": 1.0, "longitude": 1.0});
        let sent = resend_of(&content(some)).is_ok();
        assert_eq!(sent, KINDS.contains(&kind), "{kind}");
    }
}

fn ticket(state: &str, parts: Value) -> SendTicket {
    serde_json::from_value(json!({
        "ticket": "t", "client-token": "d/0", "chat": {"account": "2", "chat": "c"},
        "state": state, "created-at": 0, "updated-at": 0, "parts": parts
    }))
    .unwrap()
}

#[test]
fn a_chat_answers_with_what_failed() {
    let part = |state: &str| json!({ "state": state });
    let refused = json!({"state": "failed", "error": {
        "code": "failed", "message": "technical", "detail": {"reason": "upload"}}});
    let mine = json!({"state": "cancelled", "by": "user"});
    let told = |state, parts: &[&Value]| job::settled(&ticket(state, json!(parts)), false);
    let failed = |failed, unknown, total, reason: Option<&str>| {
        let reason = reason.map(Label::from);
        Ok(Outcome::Failed(
            missed_text(failed, unknown, total, reason).unwrap(),
        ))
    };
    let (sent, unknown) = (part("sent"), part("unknown"));
    assert_eq!(told("ended", &[&sent, &sent]), Ok(Outcome::Sent));
    assert_eq!(told("parked", &[&part("waiting")]), Ok(Outcome::Parked));
    // Cancelled by the user: neither sent nor failed.
    assert_eq!(told("ended", &[&mine, &mine]), Ok(Outcome::Skipped));
    assert_eq!(told("ended", &[&mine, &sent]), Ok(Outcome::Sent));
    // Cancelled by the host, which nobody was told.
    assert_eq!(
        told("ended", &[&sent, &part("cancelled")]),
        failed(1, 0, 2, None)
    );
    // Nothing went: the reason alone. Some went: how many did not, and why.
    assert_eq!(
        told("ended", &[&refused]),
        Ok(Outcome::Failed("upload".into()))
    );
    assert_eq!(
        told("ended", &[&sent, &refused]),
        failed(1, 0, 2, Some("upload"))
    );
    assert_eq!(
        told("ended", &[&sent, &refused, &unknown]),
        failed(1, 1, 3, Some("upload"))
    );
    // Still on its way.
    let (waiting, sending) = (part("waiting"), part("sending"));
    assert_eq!(told("queued", &[&sending, &waiting]), Err(Heard::Going));
    assert_eq!(told("sending", &[&sent, &sending]), Err(Heard::Unanswered));
    let late = job::settled(&ticket("sending", json!([sent, sending])), true);
    assert_eq!(late, Ok(Outcome::Sent));
}
