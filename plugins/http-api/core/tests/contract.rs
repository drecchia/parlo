//! What clients of the HTTP API see, against the answers of the API that was
//! part of Parlo: `contract/answers.json` was recorded by running its server
//! (`src/http_api/server.rs` of `feat/http-api`) on these requests.

mod world;

use parlo_plugin_types::{AccountState, SendTicket};
use serde_json::{Map, Value, json};
use world::{NOW, World, account};

fn cases() -> Vec<Value> {
    serde_json::from_str(include_str!("contract/answers.json")).unwrap()
}

/// A job of the older API as a record here and a send of the host's.
fn given(world: &mut World, job: &Value, settled: bool) {
    let id = job["id"].as_str().unwrap();
    let of = job["account"].as_str().unwrap_or("1");
    let to = job["to"].as_str().unwrap_or(world::CHAT);
    let state = job["state"].as_str().unwrap_or("queued");
    let updated = job["updated_at"].as_i64().unwrap_or(NOW - 30_000);
    let created = job["created_at"].as_i64().unwrap_or(NOW - 60_000);
    let part = match (state, job["failure"].as_str()) {
        ("queued", _) => "waiting",
        ("failed", Some("outcome_unknown")) => "unknown",
        (other, _) => other,
    };
    let is_over = matches!(state, "sent" | "failed" | "cancelled");
    let mut said = json!({"ticket": format!("t-{id}"), "client-token": id,
        "chat": {"account": of, "chat": to}, "created-at": created, "updated-at": updated,
        "state": if is_over { "ended" } else { state }, "attempts": job["attempts"].as_u64().unwrap_or(0),
        "retry-at": job["retry_at"], "parts": [{"state": part}]});
    if let Some(message) = job["message_id"].as_str() {
        said["parts"][0]["message"] = json!({"account": of, "chat": to, "id": message});
    }
    if let Some(error) = job["error"].as_str() {
        let passes = job["failure"] != "rejected";
        said["parts"][0]["error"] =
            json!({"code": "failed", "message": error, "retryable": passes});
    }
    if let Some(pacing) = job["pacing"].as_object() {
        said["pace"] = pace(pacing);
    }
    let said: SendTicket = serde_json::from_value(said).unwrap();
    let mut record = json!({"to": to, "type": job["type"].as_str().unwrap_or("text"),
        "size": job["file-size"].as_u64().unwrap_or(0), "created-at": created});
    if let Some(key) = job["key"].as_str() {
        record["key"] = json!(key);
        let place = (Some(of.to_owned()), format!("key/{key}"));
        world.records.insert(place, (json!(id), Default::default()));
    }
    let place = (Some(of.to_owned()), format!("job/{id}"));
    world.records.insert(place, (record, Default::default()));
    world.has_ticket(said);
    if settled && is_over {
        // Heard, and then the host forgets it.
        world.run();
        let changed = world.said(world.tickets.len() - 1);
        world.event(json!({"event": "ticket.changed@1", "ticket": changed}));
        world.run();
        world.tickets.pop();
    }
}

/// The host's names for what the API showed.
fn pace(pacing: &Map<String, Value>) -> Value {
    let mut pace = Map::new();
    for (name, value) in pacing {
        if name == "read_source" || value.is_null() {
            continue;
        }
        let mut value = value.clone();
        if let Some(text) = value.as_str() {
            value = json!(text.replace('_', "-"));
        }
        if let Some(kind) = value.get("kind").and_then(Value::as_str) {
            value["kind"] = json!(kind.replace('_', "-"));
        }
        if let Some(parts) = value.as_object_mut()
            && let Some(typing) = parts.remove("type")
        {
            parts.insert("typing".into(), typing);
        }
        pace.insert(name.replace('_', "-"), value);
    }
    Value::Object(pace)
}

fn body(request: &Value) -> Vec<u8> {
    if let Some(hex) = request["body-hex"].as_str() {
        let byte = |at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
        return (0..hex.len()).step_by(2).map(byte).collect();
    }
    let mut body = request["body"].as_str().unwrap_or_default().to_owned();
    if let Some(times) = request["fill"].as_u64() {
        let with = request["fill-with"].as_str().unwrap_or("a");
        body = body.replace("{fill}", &with.repeat(times as usize));
    }
    body.into_bytes()
}

fn answered(case: &Value, piece: usize, settled: bool) -> Value {
    let mut world = World::new();
    if let Some(accounts) = case["accounts"].as_array() {
        world.accounts = accounts
            .iter()
            .map(|given| {
                let mut account = account(given["id"].as_str().unwrap());
                if given["connected"] == false {
                    account.state = AccountState::Disconnected;
                }
                account
            })
            .collect();
    }
    world.limit = case["limit"].as_u64().or(Some(500));
    for job in case["jobs"].as_array().into_iter().flatten() {
        given(&mut world, job, settled);
    }
    if !settled {
        // What ended while Parlo was closed is found at its start.
        world.starts_again();
        world.run();
    }
    world.piece = piece;
    let request = &case["request"];
    let id = world.asks(
        request["method"].as_str().unwrap(),
        request["uri"].as_str().unwrap(),
        request["content-type"].as_str(),
        &body(request),
    );
    world.run();
    let answer = world.got(&id).expect("an answer");
    let headers: Map<_, _> = answer
        .headers
        .iter()
        .map(|(name, value)| (name.clone(), json!(value)))
        .collect();
    let body = if answer.body == http_api_core::SWAGGER {
        json!("the description")
    } else {
        serde_json::from_str(&answer.body).unwrap()
    };
    json!({"status": answer.status, "headers": headers, "body": body})
}

#[test]
fn every_answer_is_the_one_of_the_api_before() {
    let mut seen = 0;
    for case in cases().iter().filter(|case| case["host"] != true) {
        let small = body(&case["request"]).len() < 2_000;
        for piece in [if small { 1 } else { 1_000 }, 64 * 1024] {
            for settled in [false, true] {
                let answer = answered(case, piece, settled);
                assert_eq!(answer, case["answer"], "{}", case["about"]);
                seen += 1;
            }
        }
    }
    assert!(seen > 500);
}

fn manifest() -> toml::Value {
    toml::from_str(include_str!("../../parlo-plugin.toml")).unwrap()
}

/// What the host refuses before the plugin hears of it.
#[test]
fn the_host_is_told_to_refuse_in_the_same_words() {
    let manifest = manifest();
    let listener = &manifest["contributes"]["listeners@1"][0];
    let refusal = &listener["refusal"];
    let said = |code: &str| {
        let text = |table: &str| Some(refusal.get(table)?.get(code)?.as_str()?.to_owned());
        let name = text("codes").unwrap_or_else(|| code.to_owned());
        let body = refusal["body"].as_str().unwrap().replace("{code}", &name);
        let body = body.replace("{message}", &text("messages").unwrap_or_default());
        serde_json::from_str::<Value>(&body).unwrap()
    };
    let all = cases();
    let refused: Vec<_> = all.iter().filter(|case| case["host"] == true).collect();
    assert_eq!(refused.len(), 5);
    for case in refused {
        assert_eq!(said("unauthorized"), case["answer"]["body"]);
        assert_eq!(case["answer"]["headers"]["www-authenticate"], "Bearer");
    }
    // `server.rs`, a body over `BODY_LIMIT`.
    let message = "The body is unreadable or over 100 MiB.";
    let too_large = json!({"error": {"code": "too_large", "message": message}});
    assert_eq!(said("too-large"), too_large);
    assert_eq!(listener["body-max"].as_integer(), Some(100 * 1024 * 1024));
    assert_eq!(listener["port"].as_integer(), Some(8765));
    assert_eq!(said("unavailable")["error"]["code"], "account_unavailable");

    let public: Vec<_> = listener["public"].as_array().unwrap().iter().collect();
    let public: Vec<_> = public.iter().map(|route| route.as_str().unwrap()).collect();
    let open: Vec<_> = all
        .iter()
        .filter(|case| case["request"]["token"] == "none" && case["host"] != true)
        .collect();
    assert!(!open.is_empty());
    for case in open {
        let uri = case["request"]["uri"].as_str().unwrap();
        let path = uri.split('?').next().unwrap().trim_matches('/');
        assert!(public.contains(&format!("GET /{path}").as_str()), "{path}");
    }
}

/// A client made from the older description still finds everything there.
#[test]
fn the_description_only_gained() {
    fn compare(old: &Value, new: &Value, at: &str) {
        match (old, new) {
            (Value::Object(old), Value::Object(new)) => {
                for (name, old) in old {
                    // Words for people.
                    if matches!(name.as_str(), "description" | "summary" | "title") {
                        continue;
                    }
                    let at = format!("{at}/{name}");
                    let new = new.get(name).unwrap_or_else(|| panic!("{at} is gone"));
                    compare(old, new, &at);
                }
            }
            (Value::Array(old), Value::Array(new)) if at.ends_with("/enum") => {
                assert!(old.iter().all(|value| new.contains(value)), "{at}");
            }
            (Value::Array(old), Value::Array(new)) => {
                assert_eq!(old.len(), new.len(), "{at}");
                for (old, new) in old.iter().zip(new) {
                    compare(old, new, at);
                }
            }
            _ => assert_eq!(old, new, "{at}"),
        }
    }
    let old = include_str!("contract/swagger-of-the-branch.json");
    let old: Value = serde_json::from_str(old).unwrap();
    let new: Value = serde_json::from_str(http_api_core::SWAGGER).unwrap();
    compare(&old, &new, "");
    assert!(!http_api_core::SWAGGER.contains("ZapFast"));
}

/// The same requests for Parlo's own listener: those a story can ask, which
/// has no older jobs, no bytes that are not UTF-8 and nothing very long. What
/// a new message gets at random is left out.
fn story(accounts: usize) -> String {
    let text = |value: &str| json!(value).to_string();
    let mut story = format!(
        "# Written by `contract.rs` from `answers.json`, with WRITE_STORIES=1.\n\
         about = \"The listener answers as the API before, with {accounts} account(s)\"\n"
    );
    for id in 1..=accounts {
        let state = if id == 1 { "connected" } else { "disconnected" };
        story += &format!("\n[[accounts]]\nid = \"{id}\"\nstate = \"{state}\"\n");
    }
    for (id, kind) in [("5511999990000", "direct"), ("120363000000000000", "group")] {
        story += &format!("\n[[chats]]\nid = \"{id}\"\nkind = \"{kind}\"\n");
    }
    let mut all = cases();
    // While it is empty.
    all.sort_by_key(|case| case["request"]["uri"] != "/v1/queue");
    for case in all {
        let request = &case["request"];
        let body = body(request);
        let many = case["accounts"].as_array().map_or(1, Vec::len);
        let Ok(body) = String::from_utf8(body) else {
            continue;
        };
        if many != accounts || !case["jobs"].is_null() || body.len() > 2_000 {
            continue;
        }
        let answer = &case["answer"];
        let status = &answer["status"];
        let token = match request["token"].as_str() {
            None => "right",
            Some("none") => "none",
            Some(_) => "wrong",
        };
        story += &format!(
            "\n# {}\n[[steps]]\n[steps.asks]\nmethod = {}\npath = {}\ntoken = \"{token}\"\nstatus = {status}\n",
            case["about"].as_str().unwrap(),
            request["method"],
            request["uri"],
        );
        if !body.is_empty() || request.get("content-type").is_some() {
            story += &format!("text = {}\n", text(&body));
            let kind = request["content-type"].as_str().unwrap_or_default();
            story += &format!("headers = {{ content-type = {} }}\n", text(kind));
        }
        if request["method"] != "HEAD" && answer["body"].is_object() {
            let fields = |fields: &Map<String, Value>| {
                let said = fields.iter().filter(|(name, value)| {
                    let drawn = ["id", "created_at", "updated_at", "pacing", "version"];
                    !value.is_null() && !drawn.contains(&name.as_str())
                });
                let said = said.map(|(name, value)| format!("{name} = {value}"));
                said.collect::<Vec<_>>().join(", ")
            };
            let said = match answer["body"]["error"].as_object() {
                Some(error) => format!("error = {{ {} }}", fields(error)),
                None if answer["body"].get("accounts").is_some() => {
                    let of = answer["body"]["accounts"].as_array().unwrap();
                    let of = of.iter().map(|of| fields(of.as_object().unwrap()));
                    let of: Vec<_> = of.map(|of| format!("{{ {of} }}")).collect();
                    format!("accounts = [{}]", of.join(", "))
                }
                None => fields(answer["body"].as_object().unwrap()),
            };
            story += &format!("answer = {{ {said} }}\n");
        }
        let headers = answer["headers"].as_object().unwrap();
        let headers = headers.iter().filter(|(name, _)| *name != "location");
        let headers: Vec<_> = headers
            .map(|(name, value)| format!("{name} = {value}"))
            .collect();
        story += &format!("answer-headers = {{ {} }}\n", headers.join(", "));
    }
    story
}

#[test]
fn the_stories_of_the_contract_follow_the_recorded_answers() {
    for (name, accounts) in [("contract-one", 1), ("contract-two", 2)] {
        let file = format!("{}/../tests/{name}.toml", env!("CARGO_MANIFEST_DIR"));
        let story = story(accounts);
        if std::env::var_os("WRITE_STORIES").is_some() {
            std::fs::write(&file, &story).unwrap();
        }
        let there = std::fs::read_to_string(&file).unwrap();
        assert!(there.replace('\r', "") == story, "write {name}.toml again");
    }
}
