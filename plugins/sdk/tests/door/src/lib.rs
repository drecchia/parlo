//! Passes on to Parlo what another program asks, and says how it was answered.
//! Parlo's tests have this package as a fixture: they ask what must not work.

use parlo_plugin::bindings::parlo::{
    draft_chats::chats, draft_files::files, draft_manage::manage, draft_messages::messages,
    draft_outbox::outbox, draft_store::store as settings,
};
use parlo_plugin::types::{
    ChatRef, CliEnd, CliRun, Error, Event, HttpRequest, HttpResponse, IfParked, NoOwner, Op, Owner,
    PartContent, Record, RecordRef, SendRequest, SendStatus, TicketState,
};
use parlo_plugin::{Delivery, Plugin, serve, store};
use serde_json::{Value, json};

struct Door;
parlo_plugin::export!(Door);

/// Longer than any test waits.
const LONG: u64 = 120_000;

impl Plugin for Door {
    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        let Event::TicketChanged(changed) = event else {
            return Ok(());
        };
        note("changed", json!(changed.ticket.state)).await
    }

    async fn http(delivery: Delivery, request: HttpRequest) -> Result<HttpResponse, Error> {
        let path = request.path.trim_matches('/');
        if path == "panic" {
            panic!("as the test asks");
        }
        if path == "unread" {
            return Ok(says(200, json!("not read")));
        }
        let body = serve::input(&delivery.id).await?;
        let body = match parlo_plugin::read_all(body, 1 << 20).await {
            Ok(body) => String::from_utf8_lossy(&body).into_owned(),
            Err(error) => return Ok(refused(&error.code)),
        };
        if let Some(function) = path.strip_prefix("call/") {
            return Ok(pass(function, body).await);
        }
        match path {
            "echo" | "open" | "hooks/one" => Ok(says(
                200,
                json!({
                    "method": request.method, "path": request.path, "query": request.query,
                    "headers": request.headers, "body": body,
                }),
            )),
            "send" => {
                let cause = (request.query != "free").then(|| delivery.id.clone());
                let (token, chat) = body.split_once(' ').unwrap_or(("t", &body));
                Ok(send(token, chat, "from a door", cause).await)
            }
            _ => Ok(refused("no-route")),
        }
    }

    async fn cli(delivery: Delivery, run: CliRun) -> Result<CliEnd, Error> {
        if let Some(text) = run.args.get("send").and_then(|values| values.first()) {
            let cause = Some(delivery.id.clone());
            let sent = send("cli", "ana@s.whatsapp.net", text, cause).await;
            serve::respond(&delivery.id, parlo_plugin::bytes(sent.body.into())).await?;
            return Ok(CliEnd::default());
        }
        let mut input = serve::input(&delivery.id).await?;
        let (mut writer, output) = parlo_plugin::stream();
        let heard = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = heard.clone();
        // As it comes, not at the end.
        parlo_plugin::spawn(async move {
            while let Some(piece) = parlo_plugin::read_some(&mut input, 4096).await {
                counted.set(counted.get() + piece.len());
                if !writer
                    .write_all(piece.to_ascii_uppercase())
                    .await
                    .is_empty()
                {
                    break;
                }
            }
        });
        serve::respond(&delivery.id, output).await?;
        let nothing = heard.get() == 0;
        Ok(CliEnd {
            exit: if nothing { 3 } else { 0 },
            error: nothing.then(|| "Nothing was said".into()),
        })
    }
}

fn says(status: u16, body: Value) -> HttpResponse {
    HttpResponse {
        status,
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        body: body.to_string(),
    }
}

fn refused(code: &str) -> HttpResponse {
    says(400, json!({ "code": code }))
}

/// Has Parlo answer the request as it was written.
async fn pass(function: &str, request: String) -> HttpResponse {
    let answer = match function {
        "chats.get" => chats::get(request).await,
        "chats.list" => chats::list(request).await,
        "chats.contact" => chats::contact(request).await,
        "chats.lookup-phone" => chats::lookup_phone(request).await,
        "messages.query" => messages::query(request).await,
        "manage.mark-read" => manage::mark_read(request).await,
        "outbox.status" => outbox::status(request).await,
        "outbox.withdraw" => outbox::withdraw(request).await,
        "files.open" => files::open(request).await,
        "files.list" => files::list(request).await,
        "store.set-setting" => settings::set_setting(request).await,
        _ => return refused("no-function"),
    };
    let (status, body) = match answer {
        Ok(answer) => (200, answer),
        Err(error) => (400, error),
    };
    HttpResponse {
        body,
        ..says(status, Value::Null)
    }
}

/// Sends, and waits for what becomes of it. That is noted too: whoever asked
/// may have left.
async fn send(token: &str, chat: &str, text: &str, cause: Option<String>) -> HttpResponse {
    let (account, chat) = chat.split_once('/').unwrap_or(("fixture", chat));
    let chat = ChatRef {
        account: account.to_owned(),
        chat: chat.to_owned(),
    };
    let parts = vec![
        PartContent::Text {
            text: text.to_owned(),
        }
        .into(),
    ];
    let request = SendRequest {
        cause,
        if_parked: IfParked::Fail,
        ..SendRequest::new(chat, token, parts)
    };
    let sent = match parlo_plugin::outbox::send(&request).await {
        Ok(sent) => sent,
        Err(error) => {
            let _ = note("sent", json!(error.code)).await;
            return refused(&error.code);
        }
    };
    let _ = note("accepted", json!(true)).await;
    let waits = SendStatus {
        wait_ms: Some(LONG),
        ..SendStatus::of_ticket(account, sent.ticket.clone())
    };
    match parlo_plugin::outbox::sent(&waits).await {
        Ok(ticket) => {
            let became = ticket.parts.first().map(|part| part.state);
            let _ = note("sent", json!(became)).await;
            let waiting = ticket.state != TicketState::Ended;
            says(if waiting { 504 } else { 200 }, json!(ticket))
        }
        Err(error) => {
            let _ = note("sent", json!(error.code)).await;
            refused(&error.code)
        }
    }
}

async fn note(key: &str, value: Value) -> Result<(), Error> {
    let at = RecordRef {
        account: None,
        owner: Owner::None(NoOwner::None),
        key: key.to_owned(),
    };
    store::batch(vec![Op::Put(Record::new(at, value))]).await
}
