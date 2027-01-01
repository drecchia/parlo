//! What the server built into Parlo answered, byte for byte but for what is
//! named here, to a client that speaks the protocol by hand. `PARITY.md` says
//! how the files were made.

use std::collections::BTreeMap;

use parlo_plugin_types::{HttpRequest, HttpResponse};
use serde_json::{Value, json};

use crate::world::{World, golden};

/// A recorded value as the plugin has to give it.
fn expected(mut value: Value) -> Value {
    let server = golden("server.json");
    fill(&mut value, &server);
    value
}

fn fill(value: &mut Value, server: &Value) {
    match value {
        Value::String(text) => {
            if let Some(length) = text.strip_prefix("$x") {
                *text = "x".repeat(length.parse().unwrap());
                return;
            }
            if let Some(name @ ("tools" | "instructions")) = text.strip_prefix('$') {
                *value = server[name].clone();
                return fill(value, server);
            }
            // The product has another name in what people read, the page of
            // the plugin another place, and files need a folder.
            *text = text
                .replace("ZapFast", "Parlo")
                .replace(
                    "in Settings, MCP, or",
                    "in Settings, Plugins, MCP server, or",
                )
                .replace(
                    "with ZAPFAST_MCP_ALLOW_FILES=true (optionally limiting folders with \
                     ZAPFAST_MCP_FILE_ROOTS)",
                    "with \"Folders AI agents may send files from\" in Settings, Plugins, MCP \
                     server, or for `zapfast --mcp` with ZAPFAST_MCP_ALLOW_FILES=true and the \
                     folders in ZAPFAST_MCP_FILE_ROOTS",
                );
        }
        Value::Array(values) => values.iter_mut().for_each(|value| fill(value, server)),
        Value::Object(values) => {
            values.values_mut().for_each(|value| fill(value, server));
            // The object of a tool is there a second time, as a text.
            if let Some(object) = values.get("structuredContent").cloned() {
                values["content"] = json!([{ "type": "text", "text": object.to_string() }]);
            }
        }
        _ => {}
    }
}

fn header<'a>(response: &'a HttpResponse, name: &str) -> Option<&'a str> {
    let headers = &response.headers;
    let (_, value) = headers.iter().find(|(header, _)| header == name)?;
    Some(value)
}

/// The messages in a stream of events.
fn messages(response: &HttpResponse) -> Vec<Value> {
    let events = response.body.split_terminator("\n\n");
    events
        .map(|event| serde_json::from_str(event.strip_prefix("data: ").unwrap()).unwrap())
        .collect()
}

fn request(asked: &Value, session: &str) -> HttpRequest {
    let path = asked["path"].as_str().unwrap_or("/mcp");
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let headers = asked["headers"].as_object().unwrap().iter();
    HttpRequest {
        listener: "mcp".to_owned(),
        method: asked["method"].as_str().unwrap().to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers: headers
            .map(|(name, value)| {
                (
                    name.clone(),
                    value.as_str().unwrap().replace("$session", session),
                )
            })
            .collect(),
    }
}

fn body(asked: &Value) -> String {
    match (&asked["json"], asked["text"].as_str()) {
        (Value::Null, text) => text.unwrap_or_default().to_owned(),
        (json, _) => json.to_string(),
    }
}

#[test]
fn http_answers_as_it_did() {
    for case in golden("http.json").as_array().unwrap() {
        let mut world = World::new();
        let mut session = String::new();
        for step in case["steps"].as_array().unwrap() {
            let (asked, recorded) = (&step["request"], &step["response"]);
            let at = format!("{}: {asked}", case["name"]);
            let response = world.http(request(asked, &session), &body(asked));
            if asked["method"] == "GET" && response.status == 405 {
                // There is no stream to open any more: a client goes on without.
                let old = recorded["status"].as_u64().unwrap();
                assert!([200, 400, 404, 405, 406].contains(&old), "{at}");
                continue;
            }
            assert_eq!(json!(response.status), recorded["status"], "{at}");
            if let Some(id) = header(&response, "mcp-session-id") {
                assert!(id.len() >= 32 && id != session);
                session = id.to_owned();
            }
            let old = &recorded["headers"];
            assert_eq!(
                header(&response, "mcp-session-id").is_some(),
                old["mcp-session-id"].is_string(),
                "{at}"
            );
            let allowed = old["allow"]
                .as_str()
                .map(|allowed| allowed.replace("GET, ", ""));
            assert_eq!(header(&response, "allow"), allowed.as_deref(), "{at}");
            if let Some(events) = recorded["events"].as_array() {
                assert_eq!(header(&response, "content-type"), Some("text/event-stream"));
                // An event without data told how to resume the stream.
                let events = events.iter().map(|event| event["data"].clone());
                let old: Vec<_> = events.filter(|data| *data != "").map(expected).collect();
                assert_eq!(messages(&response), old, "{at}");
            } else if recorded["json"].is_object() {
                assert_eq!(header(&response, "content-type"), Some("application/json"));
                let new: Value = serde_json::from_str(&response.body).unwrap();
                assert_eq!(new, expected(recorded["json"].clone()), "{at}");
            } else if asked["method"] != "HEAD" {
                assert_eq!(json!(response.body), recorded["text"], "{at}");
            }
        }
        assert_eq!(world.logged, [""; 0]);
    }
}

fn environment(case: &Value) -> BTreeMap<String, String> {
    serde_json::from_value(case["env"].clone()).unwrap()
}

fn initialize() -> Value {
    json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "golden", "version": "1" } } })
}

fn tool_call(call: &Value) -> Value {
    let mut arguments = call["arguments"].clone();
    for value in arguments.as_object_mut().unwrap().values_mut() {
        if value.as_str().is_some_and(|text| text.starts_with("$x")) {
            *value = expected(value.clone());
        }
    }
    json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": call["tool"], "arguments": arguments } })
}

fn answer(call: &Value) -> Value {
    let mut answer = json!({ "jsonrpc": "2.0", "id": 1 });
    for key in ["result", "error"] {
        if !call[key].is_null() {
            answer[key] = expected(call[key].clone());
        }
    }
    answer
}

#[test]
fn tools_answer_over_http_as_they_did() {
    let types = ["application/json, text/event-stream", "application/json"];
    let headers =
        json!({ "accept": types[0], "content-type": types[1], "mcp-session-id": "$session" });
    let asked = json!({ "method": "POST", "headers": headers });
    for case in golden("tools.json").as_array().unwrap() {
        let mut world = World::new();
        world.env = environment(case);
        // Over HTTP this one is a setting.
        let allowed = world.env.remove("ZAPFAST_MCP_ALLOW_WRITE");
        world.allowed = allowed.is_some();
        let mut opening = request(&asked, "");
        opening.headers.retain(|(name, _)| name != "mcp-session-id");
        let opened = world.http(opening, &initialize().to_string());
        let session = header(&opened, "mcp-session-id").unwrap();
        for call in case["calls"].as_array().unwrap() {
            let response = world.http(request(&asked, session), &tool_call(call).to_string());
            assert_eq!(
                messages(&response),
                [answer(call)],
                "{}: {call}",
                case["name"]
            );
        }
    }
}

#[test]
fn tools_answer_over_a_pipe_as_they_did() {
    for case in golden("tools.json").as_array().unwrap() {
        let mut world = World::new();
        world.env = environment(case);
        let run = world.starts(&["1", "2", "3", "4"]);
        world.writes(&run, format!("{}\n", initialize()).as_bytes());
        for call in case["calls"].as_array().unwrap() {
            let answers = world.writes(&run, format!("{}\n", tool_call(call)).as_bytes());
            assert_eq!(answers, [answer(call)], "{}: {call}", case["name"]);
        }
    }
}

#[test]
fn a_pipe_goes_as_it_did() {
    for case in golden("stdio.json").as_array().unwrap() {
        let mut world = World::new();
        world.env = environment(case);
        let run = world.starts(&["1", "2", "3", "4"]);
        for line in case["lines"].as_array().unwrap() {
            let at = format!("{}: {line}", case["name"]);
            let answers = match line["in"].as_str() {
                Some("$end") => world.closes(&run),
                Some(text) => world.writes(&run, format!("{text}\n").as_bytes()),
                None => world.writes(&run, format!("{}\n", line["in"]).as_bytes()),
            };
            assert_eq!(json!(answers), expected(line["out"].clone()), "{at}");
        }
        let end = world.end(&run).expect("the run ended");
        let failed = !case["end"].is_null();
        assert_eq!(
            (end.exit != 0, end.error.is_some()),
            (failed, failed),
            "{}",
            case["name"]
        );
    }
}
