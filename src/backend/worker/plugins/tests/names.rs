//! A chat named by the privacy id it had before its number was known, in every
//! call that takes a chat or a message.

use serde_json::{Value, json};

use super::made::SENDER;
use super::*;
use crate::plugins::host::api::Api;
use crate::plugins::runtime::Function;

const PEER_LID: &str = "70000000001@lid";
const LOCKED_LID: &str = "70000000002@lid";
/// Nobody's here, and with no number.
const NOBODY_LID: &str = "70000000009@lid";
const NOBODY: &str = "15550009999@s.whatsapp.net";

const MANIFEST: &str = r#"
manifest = 1
id = "example.sender"
name = "Sender"
version = "1.0.0"
description = "Names chats"
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[capabilities]]
kind = "messages:send"

[[capabilities]]
kind = "messages:read"

[[capabilities]]
kind = "chats:manage"

[[capabilities]]
kind = "composer:edit"

[[settings]]
key = "note"
type = "string"
scope = "chat"
default = ""
label = "Note"

[[contributes.message-band]]
id = "band"

[[contributes."timeline-band@1"]]
id = "row"

[[contributes."dialog@1"]]
id = "dialog"
"#;

/// What is asked for, given the account and the chat.
type Call = (Function, fn(&str, &str) -> Value);

/// The calls that take a chat, each asked about one.
const CALLS: &[Call] = &[
    (
        Function::ChatsGet,
        |a, c| json!({"chat": {"account": a, "chat": c}}),
    ),
    (
        Function::ChatsContact,
        |a, c| json!({"account": a, "id": c}),
    ),
    (
        Function::MessagesRead,
        |a, c| json!({"messages": [{"account": a, "chat": c, "id": "m1"}], "copy": true}),
    ),
    (
        Function::MessagesQuery,
        |a, c| json!({"account": a, "chat": c, "limit": 10}),
    ),
    (
        Function::ManageMarkRead,
        |a, c| json!({"account": a, "chat": c}),
    ),
    (
        Function::EnsureLocal,
        |a, c| json!({"message": {"account": a, "chat": c, "id": "v1"}, "manual": true}),
    ),
    (
        Function::StoreBatch,
        |a, c| json!({"ops": [{"op": "put", "key": "k", "value": 1, "owner": {"account": a, "chat": c}}]}),
    ),
    (
        Function::StoreBatch,
        |a, c| json!({"ops": [{"op": "put", "key": "k", "value": 2, "owner": {"account": a, "chat": c, "id": "m1"}}]}),
    ),
    (
        Function::StoreGet,
        |a, c| json!({"key": "k", "owner": {"account": a, "chat": c}}),
    ),
    (
        Function::StoreGet,
        |a, c| json!({"key": "k", "owner": {"account": a, "chat": c, "id": "m1"}}),
    ),
    (
        Function::StoreGet,
        |a, c| json!({"key": "k", "owner": {"account": a, "chat": c, "call": "c"}}),
    ),
    (
        Function::StoreGet,
        |a, c| json!({"key": "k", "owner": {"account": a, "chat": c, "ticket": "t"}}),
    ),
    (
        Function::StoreList,
        |a, c| json!({"owner": {"account": a, "chat": c, "id": "m1"}}),
    ),
    (
        Function::StoreSetSetting,
        |a, c| json!({"key": "note", "value": "x", "chat": {"account": a, "chat": c}}),
    ),
    (
        Function::StoreSetting,
        |a, c| json!({"key": "note", "chat": {"account": a, "chat": c}}),
    ),
    (
        Function::UiSet,
        |a, c| json!({"anchor": "message-band", "keep": "stored", "key": {"account": a, "chat": c, "id": "m1"}, "tree": {"type": "Text", "spans": [{"text": "Drawn"}]}}),
    ),
    (
        Function::UiSet,
        |a, c| json!({"anchor": "timeline-band@1", "keep": "stored", "at": 1, "key": {"account": a, "chat": c, "item": "i"}, "tree": {"type": "Text", "spans": [{"text": "Row"}]}}),
    ),
    (
        Function::UiRefresh,
        |a, c| json!({"anchor": "message-band", "chat": {"account": a, "chat": c}}),
    ),
    (
        Function::UiToast,
        |a, c| json!({"text": "Hello", "chat": {"account": a, "chat": c}}),
    ),
    (
        Function::UiOpen,
        |a, c| json!({"anchor": "dialog@1", "key": {"account": a, "chat": c}, "title": "T", "tree": {"type": "Text", "spans": [{"text": "D"}]}}),
    ),
    (
        Function::UiClose,
        |a, c| json!({"anchor": "dialog@1", "key": {"account": a, "chat": c}}),
    ),
    (
        Function::ComposerCompareAndSet,
        |a, c| json!({"chat": {"account": a, "chat": c}, "text": "b", "expect": ["a"]}),
    ),
    (
        Function::OutboxSend,
        |a, c| json!({"chat": {"account": a, "chat": c}, "client-token": "one", "parts": [{"kind": "text", "text": "Hi"}]}),
    ),
];

impl Stage {
    async fn naming(&mut self) -> Api {
        let code = wat::parse_str(include_str!("guard.wat")).unwrap();
        self.install_from(&packed(MANIFEST, &code), SENDER).await;
        self.until("its code", |stage| {
            stage.shared.engine().status(SENDER).is_some()
        })
        .await;
        for _ in 0..2 {
            self.turn(Vec::new()).await;
        }
        Api::new(
            Arc::downgrade(&self.shared),
            self.shared.live(SENDER).unwrap(),
        )
    }

    fn learn(&mut self, lid: &str, chat: &str) {
        let user = |id: &str| id.split_once('@').unwrap().0.to_owned();
        self.worker.learn_lid(&user(lid), &user(chat));
    }
}

#[tokio::test]
async fn every_call_finds_a_chat_by_the_privacy_id_it_had() {
    let mut stage = Stage::new();
    let api = stage.naming().await;
    let account = stage.app.accounts[0].id.0.clone();
    for (at, (function, request)) in CALLS.iter().enumerate() {
        // Before its number is known an id names nobody, and nothing is there.
        let unknown = stage
            .calls(&api, *function, &request(&account, PEER_LID))
            .await;
        let nobody = stage
            .calls(&api, *function, &request(&account, NOBODY_LID))
            .await;
        assert_eq!(unknown, nobody, "call {at}");
    }
    stage.hears("v1", crate::util::now(), true);
    stage.learn(PEER_LID, PEER);
    stage.learn(LOCKED_LID, LOCKED);
    let mut refused = Vec::new();
    for (at, (function, request)) in CALLS.iter().enumerate() {
        // The same twice: what the first answer changed is changed by then.
        let _ = stage.calls(&api, *function, &request(&account, PEER)).await;
        let now = stage.calls(&api, *function, &request(&account, PEER)).await;
        let old = stage
            .calls(&api, *function, &request(&account, PEER_LID))
            .await;
        assert_eq!(old, now, "call {at}");
        if let Err(code) = old {
            refused.push((*function, code));
        }
        // A locked one is nobody, by either id.
        if *function == Function::OutboxSend {
            continue;
        }
        let nobody = stage
            .calls(&api, *function, &request(&account, NOBODY))
            .await;
        for id in [LOCKED, LOCKED_LID] {
            let locked = stage.calls(&api, *function, &request(&account, id)).await;
            assert_eq!(locked, nobody, "call {at} of {id}");
        }
    }
    // The others did what they are for. These saw the chat, and want a click or
    // the text they expected.
    let expected = [
        (Function::UiOpen, "needs-gesture".to_owned()),
        (Function::ComposerCompareAndSet, "busy".to_owned()),
    ];
    assert_eq!(refused, expected);
    // Filed under the number: what was written by one id is read by the other.
    let owner = |chat| json!({"account": account, "chat": chat, "id": "m1"});
    let put = json!({"ops": [{"op": "put", "key": "k", "value": 3, "owner": owner(PEER_LID)}]});
    let put = stage.calls(&api, Function::StoreBatch, &put).await;
    assert!(put.is_ok());
    let kept = json!({"key": "k", "owner": owner(PEER)});
    let kept = stage.calls(&api, Function::StoreGet, &kept).await;
    assert_eq!(kept, Ok(json!(3)));
}

/// A send to a locked chat ends as one to a number that is not on WhatsApp,
/// and the message a part copies is found in its own account.
#[tokio::test]
async fn a_send_finds_its_chat_by_either_id_and_a_locked_one_by_none() {
    let mut stage = Stage::new();
    let api = stage.naming().await;
    let account = stage.app.accounts[0].id.0.clone();
    stage.learn(PEER_LID, PEER);
    stage.learn(LOCKED_LID, LOCKED);
    let send = |chat: &str, token: &str| {
        json!({"chat": {"account": account, "chat": chat}, "client-token": token,
            "parts": [{"kind": "text", "text": "Hi"}]})
    };
    let to = stage
        .calls(&api, Function::OutboxSend, &send(PEER_LID, "a"))
        .await
        .unwrap();
    assert_eq!(to["chat"]["chat"], PEER);
    let mut said = Vec::new();
    for (chat, token) in [(LOCKED, "b"), (LOCKED_LID, "c")] {
        let mut sent = stage
            .calls(&api, Function::OutboxSend, &send(chat, token))
            .await
            .unwrap();
        for different in ["ticket", "client-token", "created-at", "updated-at"] {
            sent.as_object_mut().unwrap().remove(different);
        }
        said.push(sent);
    }
    assert_eq!(said[0], said[1]);
    assert!(stage.ours().is_empty());
}

/// What the plugin is given back names the chat as it is now.
#[tokio::test]
async fn an_answer_names_the_number() {
    let mut stage = Stage::new();
    let api = stage.naming().await;
    let account = stage.app.accounts[0].id.0.clone();
    stage.learn(PEER_LID, PEER);
    let read = json!({"messages": [{"account": account, "chat": PEER_LID, "id": "m1"}]});
    let read = stage
        .calls(&api, Function::MessagesRead, &read)
        .await
        .unwrap();
    let found = &read["messages"][0]["message"]["ref"]["chat"];
    assert_eq!(found, PEER, "{read}");
}
