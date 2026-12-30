use serde_json::json;

use super::*;
use crate::plugins::outbox::seen;
use crate::plugins::types::{ChatRef, Content, ForwardTo};

fn rows() -> Destinations {
    let rows = json!({"rows": [
        {"id": "i_3f", "section": "Tools", "label": {"verbatim": "CRM"},
         "prompt": {"label": "Prompt (optional)", "max": 4000},
         "accepts": {"max-bytes": 100},
         "else": {"key": "The selected media is too large for {name}", "args": {"name": "CRM"}}},
        {"id": "account:2", "account": "2",
         "note": {"key": "Sent from {account} as a new message, without the Forwarded label"},
         "accepts": {"kinds": ["text", "image"], "view-once": false},
         "else": {"key": "Can't be sent to another account: {kinds}"}}]});
    serde_json::from_value(rows).unwrap()
}

fn one(kind: &str) -> Selected<'_> {
    Selected {
        kind,
        view_once: false,
        size: None,
    }
}

/// A label as an English reader sees it.
fn read(label: &Label) -> String {
    match label {
        Label::Text(text) | Label::Verbatim { verbatim: text } => text.clone(),
        Label::Key { key, args } => args.iter().fold(key.clone(), |text, (name, arg)| {
            let value = match arg {
                Arg::Text(text) => text.clone(),
                Arg::Label(label) => read(label),
                other => panic!("{other:?}"),
            };
            text.replace(&format!("{{{name}}}"), &value)
        }),
    }
}

#[test]
fn a_row_says_which_messages_it_does_not_take() {
    let set = rows();
    check(&set).unwrap();
    let [tool, account] = set.rows.as_slice() else {
        panic!("two rows");
    };
    assert_eq!(refusal(account, "Shop", &[one("text"), one("image")]), None);
    let once = Selected {
        view_once: true,
        ..one("image")
    };
    let refused = refusal(account, "Shop", &[one("poll"), once, one("poll")]);
    assert_eq!(
        read(&refused.unwrap()),
        "Can't be sent to another account: polls, view-once messages"
    );
    let sized = |size| Selected {
        size: Some(size),
        ..one("video")
    };
    // All files together, and one whose size nobody declared passes.
    assert_eq!(
        refusal(tool, "", &[sized(60), sized(40), one("video")]),
        None
    );
    let refused = refusal(tool, "", &[sized(60), sized(41)]).unwrap();
    assert_eq!(read(&refused), "The selected media is too large for CRM");
    assert_eq!(
        read(&note(account, "Shop").unwrap()),
        "Sent from Shop as a new message, without the Forwarded label"
    );
}

#[test]
fn a_plugin_cannot_name_an_account_as_it_likes() {
    let mut row = rows().rows.remove(1);
    let lie = json!({"key": "Sent from {account}", "args": {"account": "Somebody else"}});
    row.note = Some(serde_json::from_value(lie).unwrap());
    assert_eq!(read(&note(&row, "Shop").unwrap()), "Sent from Shop");
}

#[test]
fn chips_follow_the_accounts_and_need_a_choice() {
    let set = rows();
    let named: Vec<(&str, &Destination)> = set.rows.iter().map(|row| ("p", row)).collect();
    let accounts = ["2", "1", "3"].map(str::to_owned);
    let chips_of = |on_screen| chips(&accounts, on_screen, &named);
    assert!(matches!(
        chips_of("1").as_slice(),
        [Chip::Plugin { row, .. }, Chip::OnScreen { account: "1" }] if row.id == "account:2"
    ));
    // Its own account is the host's, so there is nothing else to pick.
    assert_eq!(chips_of("2"), []);
    // The account was unlinked since the plugin set its row.
    assert_eq!(chips(&accounts[1..], "1", &named), []);
}

#[test]
fn rows_that_cannot_be_told_apart_are_refused() {
    for change in [
        |set: &mut Destinations| set.rows[1].id = "i_3f".into(),
        |set: &mut Destinations| set.rows[0].account = Some("2".into()),
        |set: &mut Destinations| set.rows[0].label = None,
        |set: &mut Destinations| set.rows[0].prompt.as_mut().unwrap().max = 0,
    ] {
        let mut set = rows();
        change(&mut set);
        assert_eq!(check(&set).unwrap_err().code, code::INVALID_PARAMS);
    }
}

fn offer() -> Offer {
    let chat = |account: &str, chat: &str| ChatRef {
        account: account.into(),
        chat: chat.into(),
    };
    let payload = ForwardConfirmed {
        row: "account:2".into(),
        from: chat("1", "source@g.us"),
        messages: vec!["M1".into()],
        to: vec![ForwardTo {
            chat: chat("2", "ana"),
            title: "Ana".into(),
        }],
        prompt: None,
    };
    let text = Content::Text { text: "Hi".into() };
    let seen = vec![seen(&text, None).unwrap()];
    Offer::new("p", "d_9", payload, seen, Duration::ZERO)
}

#[test]
fn only_an_answer_in_time_lets_anything_go() {
    let soon = SILENCE / 2;
    let Next::Accepted(kept) = offer().answered(Ok(()), soon) else {
        panic!("it is accepted");
    };
    assert_eq!((kept.messages.len(), kept.to), (1, vec!["ana".to_owned()]));

    let mut error = Error::new(code::FAILED, "log");
    error.detail = Some(json!({"reason": "The shop is closed"}));
    let refused = offer().answered(Err(error), soon);
    assert_eq!(refused, Next::Refused("The shop is closed".into()));

    assert!(matches!(
        offer().answered(Ok(()), SILENCE),
        Next::Refused(_)
    ));
    assert_eq!(offer().is_silent(soon), None);
    assert!(offer().is_silent(SILENCE).is_some());

    let mut offer = offer();
    assert_eq!(offer.died(soon), Next::Again);
    assert!(matches!(offer.died(soon), Next::Refused(_)));
}
