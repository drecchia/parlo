//! What the recordings do not show: a send whose turn does not come, clients
//! that cancel or leave, sessions, chats the phone locked, and what the
//! settings allow.

use parlo_plugin_types::{HttpRequest, HttpResponse, IfParked, PartContent, code};
use serde_json::{Value, json};

use crate::world::{ANA, LOCKED_FRIEND, LOCKED_GROUP, TEAM, World, golden, later, now};

const SEND: &str = "whatsapp_send_message";

fn post(session: Option<&str>) -> HttpRequest {
    let mut headers = vec![
        ("content-type".to_owned(), "application/json".to_owned()),
        (
            "accept".to_owned(),
            "application/json, text/event-stream".to_owned(),
        ),
    ];
    if let Some(session) = session {
        headers.push(("mcp-session-id".to_owned(), session.to_owned()));
    }
    HttpRequest {
        listener: "mcp".to_owned(),
        method: "POST".to_owned(),
        path: "/mcp".to_owned(),
        query: String::new(),
        headers,
    }
}

fn call(id: i64, tool: &str, arguments: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": { "name": tool, "arguments": arguments } })
    .to_string()
}

fn cancelling(id: i64) -> String {
    json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id } })
        .to_string()
}

fn initialize() -> String {
    json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": { "name": "story", "version": "1" } } })
    .to_string()
}

fn opens(world: &mut World) -> String {
    let response = world.http(post(None), &initialize());
    let mut headers = response.headers.into_iter();
    let (_, id) = headers.find(|(name, _)| name == "mcp-session-id").unwrap();
    id
}

/// What a tool said: whether it failed, and its object.
fn said(response: &HttpResponse) -> (bool, Value) {
    assert_eq!(response.status, 200, "{}", response.body);
    let message = response.body.strip_prefix("data: ").unwrap();
    let message: Value = serde_json::from_str(message).unwrap();
    outcome(&message)
}

fn outcome(message: &Value) -> (bool, Value) {
    let result = &message["result"];
    (
        result["isError"] == true,
        result["structuredContent"].clone(),
    )
}

fn uses(world: &mut World, session: &str, tool: &str, arguments: Value) -> (bool, Value) {
    said(&world.http(post(Some(session)), &call(1, tool, arguments)))
}

/// A world where agents may write.
fn writable() -> World {
    let mut world = World::new();
    world.allowed = true;
    world
}

#[test]
fn a_send_is_one_text_that_a_waiting_client_asked_for() {
    let mut world = writable();
    let session = opens(&mut world);
    let asked = json!({ "chat_id": ANA, "text": " Olá ", "reply_to": " A01 " });
    let (failed, _) = uses(&mut world, &session, SEND, asked);
    assert!(!failed);
    let [sent] = &world.sends[..] else {
        panic!("one message left");
    };
    assert_eq!(
        sent.parts[0].what,
        PartContent::Text {
            text: " Olá ".into()
        }
    );
    assert_eq!(sent.reply_to.as_deref(), Some("A01"));
    assert_eq!(
        sent.cause.as_deref(),
        Some("d_2"),
        "the delivery of the call"
    );
    assert_eq!(sent.if_parked, IfParked::Fail);
    assert!(!sent.retry);
    // Ids of deliveries begin again at each launch, and tokens are remembered.
    assert!(!sent.client_token.contains("d_"));
}

#[test]
fn a_message_whose_turn_does_not_come_is_taken_back_after_45_seconds() {
    let mut world = writable();
    let session = opens(&mut world);
    world.pace = json!({ "phase": "waiting-limits", "blocked-by": "chat-interval" });
    let started = now();
    let asked = call(1, SEND, json!({ "chat_id": ANA, "text": "[silent]" }));
    let delivery = world.asks(post(Some(&session)), &asked);
    assert_eq!(world.waiting[0].1.wait_ms, Some(45_000));
    assert!(world.response(&delivery).is_none());
    world.pace["send-at"] = json!(started + 45_000 + 11_500);
    world.goes_on(None);
    let (failed, body) = said(&world.response(&delivery).unwrap());
    assert!(failed);
    assert_eq!(body["error_code"], "timeout");
    assert_eq!(
        body["error"],
        "The message was not sent within 45 seconds, because it came too soon after another \
         message. It was taken back, so nothing was sent. Try again in 12 seconds."
    );
    assert_eq!(world.withdrawn.len(), 1);
}

#[test]
fn a_message_that_left_in_the_last_moment_is_not_called_unsent() {
    let mut world = writable();
    let session = opens(&mut world);
    world.too_late = true;
    let asked = call(1, SEND, json!({ "chat_id": ANA, "text": "[silent]" }));
    let delivery = world.asks(post(Some(&session)), &asked);
    world.goes_on(None);
    let (failed, body) = said(&world.response(&delivery).unwrap());
    assert!(!failed, "{body}");
    assert_eq!(
        (&body["status"], &body["message_id"]),
        (&json!("pending"), &json!("LATE"))
    );
}

#[test]
fn a_message_that_waited_for_its_turn_and_left_is_sent() {
    let mut world = writable();
    let session = opens(&mut world);
    let asked = call(1, SEND, json!({ "chat_id": ANA, "text": "[silent]" }));
    let delivery = world.asks(post(Some(&session)), &asked);
    later(20_000);
    // The host may answer before the time is over, with nothing new.
    world.goes_on(Some(json!({ "state": "waiting" })));
    assert_eq!(world.waiting[0].1.wait_ms, Some(25_000));
    let message = json!({ "account": "1", "chat": ANA, "id": "OUT1" });
    world.goes_on(Some(json!({ "state": "sent", "message": message })));
    let (failed, body) = said(&world.response(&delivery).unwrap());
    assert!(!failed);
    assert_eq!(
        (&body["status"], &body["message_id"]),
        (&json!("sent"), &json!("OUT1"))
    );
    assert!(world.withdrawn.is_empty());
}

#[test]
fn a_check_that_holds_a_message_says_that_only_the_user_can_let_it_through() {
    let mut world = writable();
    let session = opens(&mut world);
    let asked = json!({ "chat_id": ANA, "text": "[held]" });
    let (failed, body) = uses(&mut world, &session, SEND, asked);
    assert!(failed);
    assert_eq!(body["error_code"], "held");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .ends_with("Nothing was sent.")
    );
}

#[test]
fn a_cancelled_send_is_taken_back_and_has_no_answer() {
    let mut world = writable();
    let session = opens(&mut world);
    let asked = call(7, SEND, json!({ "chat_id": ANA, "text": "[silent]" }));
    let delivery = world.asks(post(Some(&session)), &asked);
    // Another request's cancelling, and one of another session, change nothing.
    let other = opens(&mut world);
    world.http(post(Some(&session)), &cancelling(8));
    world.http(post(Some(&other)), &cancelling(7));
    assert!(world.response(&delivery).is_none());
    let cancelled = world.http(post(Some(&session)), &cancelling(7));
    assert_eq!(cancelled.status, 202);
    let response = world.response(&delivery).unwrap();
    assert_eq!((response.status, response.body.as_str()), (200, ""));
    assert_eq!(world.withdrawn.len(), 1);
}

#[test]
fn a_client_that_leaves_or_ends_its_session_takes_its_message_back() {
    let mut world = writable();
    let session = opens(&mut world);
    let asked = call(1, SEND, json!({ "chat_id": ANA, "text": "[silent]" }));
    let delivery = world.asks(post(Some(&session)), &asked);
    world.leaves(&delivery);
    assert_eq!(world.withdrawn.len(), 1);

    world.asks(post(Some(&session)), &asked);
    let mut end = post(Some(&session));
    end.method = "DELETE".to_owned();
    assert_eq!(world.http(end, "").status, 202);
    assert_eq!(world.withdrawn.len(), 2);
}

#[test]
fn a_pipe_answers_beside_a_send_that_waits_and_takes_back_a_cancelled_one() {
    let mut world = World::new();
    let write = ("ZAPFAST_MCP_ALLOW_WRITE".to_owned(), "true".to_owned());
    world.env = [write].into();
    let run = world.starts(&[]);
    // However the input is cut.
    let first = format!("{}\r\n", initialize());
    let (head, tail) = first.split_at(20);
    assert!(world.writes(&run, head.as_bytes()).is_empty());
    assert_eq!(world.writes(&run, tail.as_bytes()).len(), 1);

    let send = |id| {
        format!(
            "{}\n",
            call(id, SEND, json!({ "chat_id": ANA, "text": "[silent]" }))
        )
    };
    let ping = "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}\n";
    let answers = world.writes(&run, format!("{}{ping}{}", send(1), send(2)).as_bytes());
    assert_eq!(
        answers,
        [json!({ "jsonrpc": "2.0", "id": 9, "result": {} })]
    );
    assert!(
        world
            .writes(&run, format!("{}\n", cancelling(1)).as_bytes())
            .is_empty()
    );
    assert_eq!(world.withdrawn, ["t_1"]);

    // Closing the input leaves the other one a last moment.
    assert!(world.closes(&run).is_empty());
    assert!(world.end(&run).is_none());
    world
        .waiting
        .retain(|(_, asked)| asked.ticket.as_deref() == Some("t_2"));
    let message = json!({ "account": "1", "chat": ANA, "id": "OUT2" });
    let answers = world.goes_on(Some(json!({ "state": "sent", "message": message })));
    assert_eq!(outcome(&answers[0]).1["status"], "sent");
    assert_eq!(world.end(&run).unwrap().exit, 0);
}

#[test]
fn a_pipe_that_closed_does_not_wait_for_long() {
    let mut world = World::new();
    let write = ("ZAPFAST_MCP_ALLOW_WRITE".to_owned(), "1".to_owned());
    world.env = [write].into();
    let run = world.starts(&[]);
    let send = call(1, SEND, json!({ "chat_id": ANA, "text": "[silent]" }));
    world.writes(&run, format!("{}\n{send}\n", initialize()).as_bytes());
    world.closes(&run);
    assert!(world.end(&run).is_none());
    assert!(world.time_is_up().is_empty());
    assert_eq!(world.end(&run).unwrap().exit, 0);
    assert_eq!(world.withdrawn.len(), 1);
}

#[test]
fn an_id_used_twice_at_once_has_two_answers() {
    let (mut world, session, run) = both_doors();
    let send = call(1, SEND, json!({ "chat_id": ANA, "text": "[silent]" }));
    let status = call(1, "whatsapp_status", json!({}));
    let sent = |chat: &str| {
        let message = json!({ "account": "1", "chat": chat, "id": "OUT" });
        Some(json!({ "state": "sent", "message": message }))
    };

    let open = format!("{send}\n{status}\n");
    assert_eq!(world.writes(&run, open.as_bytes()).len(), 1);
    world.closes(&run);
    assert!(world.end(&run).is_none(), "the send is still under way");
    let answers = world.goes_on(sent(ANA));
    assert_eq!(outcome(&answers[0]).1["status"], "sent");
    assert_eq!(world.end(&run).unwrap().exit, 0);

    let open = world.asks(post(Some(&session)), &send);
    world.http(post(Some(&session)), &status);
    world.http(post(Some(&session)), &cancelling(1));
    assert_eq!(world.withdrawn.len(), 1, "it can still be cancelled");
    assert!(world.response(&open).is_some());
}

#[test]
fn a_line_of_over_16_mib_is_dropped() {
    let mut world = World::new();
    let run = world.starts(&[]);
    world.writes(&run, format!("{}\n", initialize()).as_bytes());
    let mebibyte = vec![b' '; 1 << 20];
    for _ in 0..17 {
        assert!(world.writes(&run, &mebibyte).is_empty());
    }
    let ping = |id| format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"ping\"}}\n");
    assert!(world.writes(&run, ping(1).as_bytes()).is_empty());
    assert_eq!(world.writes(&run, ping(2).as_bytes())[0]["id"], 2);
}

#[test]
fn a_run_serves_the_account_on_screen_or_those_it_names() {
    let status = |world: &mut World, run: &str| {
        let ask = format!(
            "{}\n{}\n",
            initialize(),
            call(1, "whatsapp_status", json!({}))
        );
        let answers = world.writes(run, ask.as_bytes());
        let accounts = outcome(&answers[1]).1["accounts"].clone();
        let accounts = accounts.as_array().unwrap().iter();
        accounts
            .map(|account| (account["account_id"].clone(), account["default"] == true))
            .collect::<Vec<_>>()
    };
    let mut world = World::new();
    let run = world.starts(&[]);
    assert_eq!(status(&mut world, &run), [(json!("1"), true)]);
    let run = world.starts(&["2", "1", "2"]);
    assert_eq!(
        status(&mut world, &run),
        [(json!("1"), false), (json!("2"), true)]
    );
    let run = world.starts(&["1", "7"]);
    let end = world.end(&run).unwrap();
    assert_eq!(end.exit, 1);
    let error = json!(end.error).to_string();
    assert!(error.contains("There is no account {id}") && error.contains("1, 2, 3, 4"));
}

#[test]
fn a_session_ends_after_five_minutes_without_use() {
    let mut world = World::new();
    let session = opens(&mut world);
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string();
    for _ in 0..3 {
        later(4 * 60_000);
        assert_eq!(world.http(post(Some(&session)), &ping).status, 200);
    }
    later(5 * 60_000);
    let gone = world.http(post(Some(&session)), &ping);
    assert_eq!(
        (gone.status, gone.body.as_str()),
        (404, "Not Found: Session not found")
    );
}

#[test]
fn a_session_stays_with_the_account_it_began_with() {
    let mut world = World::new();
    world.data["accounts"][1]["state"] = json!("connected");
    let session = opens(&mut world);
    // The user looks at the other account.
    world.data["accounts"][0]["default"] = json!(false);
    world.data["accounts"][1]["default"] = json!(true);
    let (_, body) = uses(&mut world, &session, "whatsapp_list_chats", json!({}));
    assert_eq!(body["account_id"], "1");
    let (_, body) = uses(&mut world, &session, "whatsapp_status", json!({}));
    assert_eq!(body["accounts"][0]["default"], true);
    let later = opens(&mut world);
    let asked = json!({ "chat_id": ANA });
    let (_, body) = uses(&mut world, &later, "whatsapp_get_messages", asked);
    assert_eq!(
        body["error_code"], "not_ready",
        "account 2 is not open: {body}"
    );
}

#[test]
fn an_account_that_opens_meanwhile_answers_and_one_that_does_not_says_so() {
    let mut world = World::new();
    world.data["accounts"][0]["state"] = json!("starting");
    world.data["accounts"][0]["open"] = json!(false);
    let session = opens(&mut world);
    let began = now();
    let (failed, body) = uses(&mut world, &session, "whatsapp_list_chats", json!({}));
    assert!(failed);
    assert_eq!(body["error_code"], "not_ready");
    assert_eq!(now() - began, 45_000);
}

/// The whole of what the phone locked, as a word in any answer would show it.
fn shows_a_locked_chat(text: &str) -> bool {
    // The number is in what the client itself asked about, or nowhere.
    ["Hidden", "nobody may see", "secret", "H01", "H02"]
        .iter()
        .any(|word| text.contains(word))
}

#[test]
fn a_locked_chat_looks_like_none_in_every_tool() {
    let mut world = writable();
    world.folders = json!([{ "root": "r_1", "name": "Out", "writable": false }]);
    let session = opens(&mut world);
    let tools = golden("server.json")["tools"].as_array().unwrap().len();
    let asks = [
        ("whatsapp_status", json!({})),
        ("whatsapp_list_chats", json!({})),
        ("whatsapp_get_messages", json!({ "limit": 5 })),
        ("whatsapp_search_messages", json!({ "query": "invoice" })),
        ("whatsapp_get_contact", json!({})),
        (SEND, json!({ "text": "hi" })),
        (
            "whatsapp_send_file",
            json!({ "path": "$files/sub/report.txt" }),
        ),
        ("whatsapp_mark_read", json!({})),
    ];
    assert_eq!(asks.len(), tools, "a new tool is not tried here");
    let people = [LOCKED_FRIEND, "5511999990000@s.whatsapp.net"];
    let groups = [LOCKED_GROUP, "120363000000000777@g.us"];
    let digits = people.map(|id| id.split('@').next().unwrap());
    for (tool, arguments) in asks {
        for (key, [locked, unknown]) in [
            ("chat_id", people),
            ("chat_id", groups),
            ("chat_id", digits),
            ("phone", digits),
        ] {
            if tool == "whatsapp_search_messages" && key == "phone" {
                continue;
            }
            let answers = [locked, unknown].map(|id| {
                let mut arguments = arguments.clone();
                if !["whatsapp_status", "whatsapp_list_chats"].contains(&tool) {
                    arguments[key] = json!(id);
                }
                uses(&mut world, &session, tool, arguments)
            });
            assert_eq!(answers[0], answers[1], "{tool} {key} {locked}");
            assert!(!shows_a_locked_chat(&json!(answers).to_string()), "{tool}");
        }
    }
    let words = json!({ "query": "hidden", "include_archived": true });
    let (_, body) = uses(&mut world, &session, "whatsapp_list_chats", words);
    assert_eq!(body["total_matching"], 0);
    let everywhere = json!({ "query": "invoice", "limit": 50 });
    let (_, body) = uses(&mut world, &session, "whatsapp_search_messages", everywhere);
    assert_eq!(body["more_available"], false);
    assert!(!shows_a_locked_chat(&body.to_string()));
    assert!(world.sends.is_empty() && world.marked.is_empty());
    assert!(world.logged.is_empty());
}

/// A world where agents may write over both doors, and the run of its pipe.
fn both_doors() -> (World, String, String) {
    let mut world = writable();
    world.folders = json!([{ "root": "r_1", "name": "Out", "writable": false }]);
    world.env = ["ZAPFAST_MCP_ALLOW_WRITE", "ZAPFAST_MCP_ALLOW_FILES"]
        .map(|name| (name.to_owned(), "true".to_owned()))
        .into();
    let session = opens(&mut world);
    let run = world.starts(&[]);
    world.writes(&run, format!("{}\n", initialize()).as_bytes());
    (world, session, run)
}

const FILE: &str = "whatsapp_send_file";
/// Chats that can be written to, each with one that does not exist.
const VISIBLE_AND_NOBODY: [[&str; 2]; 2] = [
    [TEAM, "120363000000000777@g.us"],
    [ANA, "5511999990000@s.whatsapp.net"],
];

#[test]
fn a_chat_locked_right_before_a_send_answers_as_one_that_does_not_exist() {
    for (tool, content) in [
        (SEND, json!({ "text": "hi" })),
        (FILE, json!({ "path": "$files/sub/report.txt" })),
    ] {
        for [visible, nobody] in VISIBLE_AND_NOBODY {
            let ask = |id: &str| {
                let mut arguments = content.clone();
                arguments["chat_id"] = json!(id);
                call(1, tool, arguments)
            };
            let answers = [(visible, Some(visible)), (nobody, None)].map(|(id, locked)| {
                let (mut world, session, _) = both_doors();
                world.locks_before_a_send = locked;
                let over_http = world.http(post(Some(&session)), &ask(id));
                assert!(world.sends.is_empty() && world.logged.is_empty());

                let (mut world, _, run) = both_doors();
                world.locks_before_a_send = locked;
                let over_a_pipe = world.writes(&run, format!("{}\n", ask(id)).as_bytes());
                assert!(world.sends.is_empty() && world.logged.is_empty());
                (over_http, over_a_pipe)
            });
            assert_eq!(answers[0], answers[1], "{tool} {visible}");
            let (over_http, over_a_pipe) = &answers[0];
            let (failed, body) = said(over_http);
            assert_eq!(outcome(&over_a_pipe[0]), (failed, body.clone()));
            assert!(failed);
            assert_eq!(body["error_code"], "not_found");
        }
    }
}

#[test]
fn a_chat_locked_while_its_message_waits_answers_as_one_that_does_not_exist() {
    for [visible, nobody] in VISIBLE_AND_NOBODY {
        let ask = |id: &str| call(1, SEND, json!({ "chat_id": id, "text": "[silent]" }));
        let (mut world, session, run) = both_doors();
        let nobody = (
            world.http(post(Some(&session)), &ask(nobody)),
            world.writes(&run, format!("{}\n", ask(nobody)).as_bytes()),
        );

        // The send ends with the reason, or Parlo no longer knows it.
        let message = json!({ "account": "1", "chat": visible, "id": "SECRET" });
        let ended = json!({ "state": "failed", "message": message,
            "error": { "code": code::OUT_OF_SCOPE, "message": "" } });
        for part in [Some(ended), None] {
            let locks = |world: &mut World| match part.clone() {
                Some(part) => world.goes_on(Some(part)),
                None => world.refuses(code::OUT_OF_SCOPE),
            };
            let (mut world, session, run) = both_doors();
            let open = world.asks(post(Some(&session)), &ask(visible));
            assert!(world.response(&open).is_none());
            assert!(locks(&mut world).is_empty());
            assert_eq!(world.response(&open).unwrap(), nobody.0, "{visible}");

            let open = world.writes(&run, format!("{}\n", ask(visible)).as_bytes());
            assert!(open.is_empty());
            assert_eq!(locks(&mut world), nobody.1, "{visible}");
        }
    }
}

#[test]
fn a_message_of_a_chat_locked_while_it_was_searched_is_left_out() {
    let mut world = World::new();
    let session = opens(&mut world);
    let mut chats = |lock: Option<&'static str>| {
        world.locks_after_a_search = lock;
        let asked = json!({ "query": "invoice" });
        let (_, body) = uses(&mut world, &session, "whatsapp_search_messages", asked);
        let hits = body["results"].as_array().unwrap().iter();
        hits.map(|hit| hit["chat_id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(chats(None), [ANA, ANA, TEAM]);
    assert_eq!(chats(Some(TEAM)), [ANA, ANA]);
}

#[test]
fn over_http_the_settings_allow_writing_and_a_folder_allows_files() {
    let permissions = |world: &mut World| {
        let session = opens(world);
        let (_, body) = uses(world, &session, "whatsapp_status", json!({}));
        let allowed = &body["permissions"];
        assert_eq!(allowed["read"], true);
        ["send_message", "send_file", "mark_read"].map(|key| allowed[key] == true)
    };
    let mut world = World::new();
    world.folders = json!([{ "root": "r_1", "name": "Out", "writable": false }]);
    let write = ("ZAPFAST_MCP_ALLOW_WRITE".to_owned(), "true".to_owned());
    world.env = [write].into();
    assert_eq!(permissions(&mut world), [false; 3], "the setting decides");
    world.allowed = true;
    assert_eq!(permissions(&mut world), [true; 3]);
    world.folders = json!([]);
    assert_eq!(permissions(&mut world), [true, false, true]);
    world.folders = json!([{ "root": "r_1", "name": "Out", "writable": false }]);
    let files = ("ZAPFAST_MCP_ALLOW_FILES".to_owned(), "false".to_owned());
    world.env = [files].into();
    assert_eq!(permissions(&mut world), [true, false, true]);
}

#[test]
fn a_folder_in_the_settings_opens_no_files_to_a_pipe() {
    let mut world = World::new();
    world.allowed = true;
    world.folders = json!([{ "root": "r_1", "name": "Out", "writable": false }]);
    let status = call(1, "whatsapp_status", json!({}));
    for (write, expected) in [("maybe", false), ("on", true)] {
        let write = ("ZAPFAST_MCP_ALLOW_WRITE".to_owned(), write.to_owned());
        world.env = [write].into();
        let run = world.starts(&[]);
        let answers = world.writes(&run, format!("{}\n{status}\n", initialize()).as_bytes());
        let allowed = outcome(&answers[1]).1["permissions"].clone();
        assert_eq!(allowed["send_message"], expected);
        assert_eq!(allowed["send_file"], false);
    }
}

#[test]
fn a_file_goes_as_what_it_is() {
    let mut world = writable();
    world.folders = json!([{ "root": "r_1", "name": "Out", "writable": false }]);
    let session = opens(&mut world);
    let mut sends = |name: &str, caption: Value| {
        let path = format!("$files/sub/{name}");
        let asked = json!({ "chat_id": ANA, "path": path, "caption": caption });
        let answer = uses(&mut world, &session, "whatsapp_send_file", asked);
        let part = world.sends.last().map(|sent| json!(sent.parts[0].what));
        (answer, part.unwrap_or_default())
    };
    for (name, caption, kind) in [
        ("photo.jpg", json!("Look"), "image"),
        ("film.mp4", json!("Look"), "video"),
        ("song.mp3", json!(null), "audio"),
        // A sound has no caption, so that one goes as a file.
        ("song.mp3", json!("Look"), "document"),
        ("report.txt", json!("Look"), "document"),
    ] {
        let ((failed, _), part) = sends(name, caption.clone());
        assert!(!failed);
        assert_eq!(
            (&part["kind"], &part["blob"]),
            (&json!(kind), &json!("b_1"))
        );
        assert_eq!(part["caption"], caption);
        assert_ne!(part["voice"], json!(true));
    }
    let ((failed, body), _) = sends("huge.bin", json!(null));
    assert!(failed);
    assert_eq!(
        body["error"],
        "The file is larger than the 64 MiB this server sends."
    );
}

#[test]
fn what_parlo_refuses_is_told_by_its_code_alone() {
    let mut world = World::new();
    let session = opens(&mut world);
    // The list of an account that says it is open, and is not.
    world.data["accounts"][0]["state"] = json!("connecting");
    world.fails = Some(code::UNAVAILABLE);
    let (failed, body) = uses(&mut world, &session, "whatsapp_list_chats", json!({}));
    assert!(failed);
    assert_eq!(body["error_code"], "not_ready");
    world.fails = Some(code::FAILED);
    let (_, body) = uses(&mut world, &session, "whatsapp_list_chats", json!({}));
    assert_eq!(body["error"], "Parlo could not do this (failed).");
}

#[test]
fn it_is_ready_where_nothing_old_is_handed_over() {
    let mut world = World::new();
    assert_eq!(world.ready(), Some(Ok(Value::Null)));
    assert!(world.logged.is_empty());
}
