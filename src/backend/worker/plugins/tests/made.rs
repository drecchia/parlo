//! What a plugin sends, through a real worker and its encrypted archive, up to
//! where the network would take it.

use serde_json::{Value, json};

use super::*;
use crate::plugins::host::api::Api;
use crate::plugins::outbox::{Confirmation, confirm, seen};
use crate::plugins::runtime::{Function, HostApi as _, HostCall};
use crate::plugins::types::{ChatRef, Content as Told, SendTicket, code};

pub(super) const SENDER: &str = "example.sender";
const MANIFEST: &str = r#"
manifest = 1
id = "example.sender"
name = "Sender"
version = "1.0.0"
description = "Sends"
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[capabilities]]
kind = "messages:send"

[[capabilities]]
kind = "messages:read"
"#;

impl Stage {
    async fn sender(&mut self) -> Api {
        let code = wat::parse_str(include_str!("guard.wat")).unwrap();
        self.install_from(&packed(MANIFEST, &code), SENDER).await;
        self.until("its code", |stage| {
            stage.shared.engine().status(SENDER).is_some()
        })
        .await;
        // One frame tells the worker of it, and the worker hears it in the next.
        for _ in 0..2 {
            self.turn(Vec::new()).await;
        }
        Api::new(
            Arc::downgrade(&self.shared),
            self.shared.live(SENDER).unwrap(),
        )
    }

    pub(super) async fn calls(&mut self, api: &Api, function: Function, request: &Value) -> Answer {
        let mut answer = api.call(HostCall {
            function,
            request: request.to_string().into(),
            instance: 0,
            from: None,
        });
        loop {
            if let Ok(answer) = tokio::time::timeout(Duration::from_millis(5), &mut answer).await {
                return answer
                    .map(|text| serde_json::from_str(&text).unwrap())
                    .map_err(|error| error.code);
            }
            self.turn(Vec::new()).await;
        }
    }

    /// The user confirmed that these texts go to the chat, by their ids.
    fn confirmed(&self, cause: &str, texts: &[(&str, &str)]) {
        let as_seen = |text: &str| seen(&Told::Text { text: text.into() }, None).unwrap();
        let confirmation = Confirmation {
            plugin: SENDER.into(),
            cause: cause.into(),
            from: ChatRef {
                account: "other".into(),
                chat: "from".into(),
            },
            messages: texts
                .iter()
                .map(|(id, text)| ((*id).to_owned(), as_seen(text)))
                .collect(),
            to: vec![PEER.into()],
        };
        let now = jiff::Timestamp::now().as_millisecond();
        confirm(self.worker.archive.plugin_data(), &confirmation, now).unwrap();
    }
}

type Answer = Result<Value, String>;

fn text(id: &str, text: &str) -> Value {
    json!({
        "kind": "text", "text": text,
        "of": { "account": "other", "chat": "from", "id": id },
    })
}

#[tokio::test]
async fn a_confirmed_text_is_a_message_of_ours_and_says_how_it_went() {
    let mut stage = Stage::new();
    stage.connect().await;
    let api = stage.sender().await;
    let account = stage.app.accounts[0].id.0.clone();
    stage.confirmed("f1", &[("a", "First"), ("b", "Second")]);
    let send = |token: &str, parts: Vec<Value>| {
        json!({
            "chat": { "account": account, "chat": PEER }, "client-token": token,
            "cause": "f1", "parts": parts,
        })
    };

    // What was not confirmed never becomes a ticket.
    let other = send("x", vec![text("a", "Another")]);
    let refused = stage.calls(&api, Function::OutboxSend, &other).await;
    assert_eq!(refused.unwrap_err(), code::CHANGED);
    assert!(stage.ours().is_empty());

    let both = send("t", vec![text("a", "First"), text("b", "Second")]);
    let made = stage
        .calls(&api, Function::OutboxSend, &both)
        .await
        .unwrap();
    let made: SendTicket = serde_json::from_value(made).unwrap();
    let ended = json!({ "account": account, "client-token": "t", "wait-ms": 20_000 });
    let ended = stage
        .calls(&api, Function::OutboxStatus, &ended)
        .await
        .unwrap();
    // The client has no connection, and says so: neither left.
    assert_eq!(ended["ticket"], made.ticket.as_str());
    for part in ended["parts"].as_array().unwrap() {
        assert_eq!(part["state"], "failed", "{ended}");
        assert_eq!(part["error"]["code"], code::OFFLINE);
    }
    assert_eq!(stage.ours(), ["First", "Second"], "one message each");
    // The same call after its answer was lost: the same ticket, no new message.
    let again = stage
        .calls(&api, Function::OutboxSend, &both)
        .await
        .unwrap();
    assert_eq!(again["ticket"], made.ticket.as_str());
    assert_eq!(stage.ours().len(), 2);
}

#[tokio::test]
async fn a_send_that_waits_keeps_its_file_until_it_is_taken_back() {
    let mut stage = Stage::new();
    stage.connect().await;
    let api = stage.sender().await;
    let account = stage.app.accounts[0].id.0.clone();
    stage.hears("v1", crate::util::now(), true);
    let local =
        json!({ "message": { "account": account, "chat": PEER, "id": "v1" }, "manual": true });
    let local = stage
        .calls(&api, Function::EnsureLocal, &local)
        .await
        .unwrap();
    let send = json!({
        "chat": { "account": account, "chat": PEER }, "client-token": "t",
        "parts": [{ "kind": "document", "blob": local["blob"], "name": "notes.ogg" }],
    });
    // Ada wrote a moment ago: it answers her, in the paced line.
    stage
        .calls(&api, Function::OutboxSend, &send)
        .await
        .unwrap();
    let folder = stage.folder.path().join("plugins/sends");
    let kept = || std::fs::read_dir(&folder).map_or(0, |files| files.count());
    assert_eq!(kept(), 1);
    let status = json!({ "account": account, "client-token": "t" });
    let waits = stage
        .calls(&api, Function::OutboxStatus, &status)
        .await
        .unwrap();
    assert_eq!(waits["parts"][0]["state"], "waiting", "{waits}");
    let taken = stage
        .calls(&api, Function::OutboxWithdraw, &status)
        .await
        .unwrap();
    assert_eq!(taken["withdrawn"], true, "{taken}");
    assert_eq!(kept(), 0);
    assert!(stage.ours().is_empty());
}
