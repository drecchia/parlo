//! Who may ask a plugin's listener, and what is left of one who leaves.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};

use super::super::super::doors::{Closed, Config, Fault, State};
use super::*;

/// `plugins/sdk/tests/door`: passes on what it is asked.
const DOOR: &[u8] =
    include_bytes!("../../../../tests/fixtures/plugins/example.door-0.0.1.parlo-plugin");

#[test]
fn nobody_gets_in_without_the_token() {
    play(
        DOOR,
        r#"
[[steps]]
asks = { path = "/echo?a=1", status = 200, answer = { method = "GET", path = "/echo", query = "a=1" } }
[[steps]]
asks = { path = "/echo", token = "none", status = 401, answer = { no = "unauthorized" }, answer-headers = { www-authenticate = "Bearer" } }
[[steps]]
asks = { path = "/echo", token = "wrong", status = 401 }
# It is not said which addresses there are.
[[steps]]
asks = { path = "/nowhere", token = "none", status = 401 }
[[steps]]
asks = { path = "/echo", token = "none", headers = { authorization = "Basic dXNlcjpwYXNz" }, status = 401 }
[[steps]]
asks = { path = "/open", token = "none", status = 200 }
[[steps]]
asks = { path = "/open/", token = "none", status = 200 }
# Only as the manifest has it.
[[steps]]
asks = { method = "POST", path = "/open", token = "none", status = 401 }
[[steps]]
asks = { path = "/hooks/one", token = "none", status = 401 }
[[steps]]
asks = { path = "/OPEN", token = "none", status = 401 }
[[steps]]
asks = { path = "/open/../echo", token = "none", status = 401 }
[[steps]]
asks = { path = "/%6Fpen", token = "none", status = 401 }
"#,
    )
    .unwrap();
}

#[test]
fn a_page_of_another_site_does_not_get_in() {
    play(
        DOOR,
        r#"
# A name that leads here (DNS rebinding), also with the right token and for what
# is public.
[[steps]]
asks = { path = "/echo", headers = { host = "evil.example" }, status = 403, answer = { no = "forbidden" } }
[[steps]]
asks = { path = "/echo", headers = { host = "evil.example:18765" }, status = 403 }
[[steps]]
asks = { path = "/echo", headers = { host = "127.0.0.1.evil.example" }, status = 403 }
[[steps]]
asks = { path = "/echo", headers = { host = "127.0.0.1@evil.example" }, status = 403 }
[[steps]]
asks = { path = "/echo", headers = { host = "" }, status = 403 }
[[steps]]
asks = { path = "/open", token = "none", headers = { host = "evil.example" }, status = 403 }
[[steps]]
asks = { path = "/echo", headers = { host = "localhost:18765" }, status = 200 }
[[steps]]
asks = { path = "/echo", headers = { host = "[::1]:18765" }, status = 200 }
# A page says where it is from.
[[steps]]
asks = { path = "/echo", headers = { origin = "http://evil.example" }, status = 403 }
[[steps]]
asks = { path = "/echo", headers = { origin = "null" }, status = 403 }
[[steps]]
asks = { path = "/echo", headers = { origin = "http://127.0.0.1:1" }, status = 403 }
[[steps]]
asks = { path = "/echo", headers = { origin = "https://127.0.0.1:18765" }, status = 403 }
[[steps]]
asks = { path = "/echo", headers = { origin = "http://127.0.0.1:18765" }, status = 200 }
[[steps]]
asks = { path = "/echo", headers = { origin = "https://good.example.evil" }, status = 403 }
# One the manifest lists is let in with the token, and the browser is told.
[[steps]]
asks = { path = "/echo", headers = { origin = "https://good.example" }, status = 200, answer-headers = { access-control-allow-origin = "https://good.example" } }
[[steps]]
asks = { path = "/echo", token = "none", headers = { origin = "https://good.example" }, status = 401 }
[[steps]]
asks = { method = "OPTIONS", path = "/echo", token = "none", headers = { origin = "https://good.example", access-control-request-method = "POST" }, status = 204 }
[[steps]]
asks = { method = "OPTIONS", path = "/echo", token = "none", headers = { origin = "http://evil.example", access-control-request-method = "POST" }, status = 403 }
# A public address is for anyone's page to call.
[[steps]]
asks = { method = "POST", path = "/hooks/one", token = "none", headers = { origin = "http://evil.example" }, text = "{}", status = 200 }
"#,
    )
    .unwrap();
}

#[test]
fn a_body_that_is_too_large_an_app_lock_and_a_trap_are_said_in_the_plugins_shape() {
    let (fits, large) = ("a".repeat(1000), "a".repeat(1001));
    let story = r#"
[[steps]]
asks = { method = "POST", path = "/echo", text = "FITS", status = 200, answer = { body = "FITS" } }
[[steps]]
asks = { method = "POST", path = "/echo", text = "LARGE", status = 413, answer = { no = "too_much" } }
# A plugin may answer without reading.
[[steps]]
asks = { method = "POST", path = "/unread", text = "hello", status = 200 }
[[steps]]
locks = true
[[steps]]
asks = { path = "/echo", status = 503, answer = { no = "unavailable" } }
[[steps]]
asks = { path = "/open", token = "none", status = 503 }
# Who has no token hears nothing of the lock.
[[steps]]
asks = { path = "/echo", token = "none", status = 401 }
[[steps]]
locks = false
[[steps]]
asks = { path = "/echo", status = 200 }
[[steps]]
asks = { path = "/panic", status = 503 }
[[steps]]
asks = { path = "/echo", status = 200 }
"#;
    let story = story.replace("FITS", &fits).replace("LARGE", &large);
    play(DOOR, &story).unwrap();
}

#[test]
fn a_plugin_others_reach_sees_no_locked_chat() {
    play(
        DOOR,
        r#"
[[chats]]
id = "15550001111"
name = "Ana"
[[chats]]
id = "15550002222"
name = "Hidden"
locked = true
[[chats]]
id = "team"
name = "Hidden team"
kind = "group"
locked = true
[[messages]]
id = "m1"
chat = "15550001111"
text = "the plan"
[[messages]]
id = "m2"
chat = "15550002222"
text = "the other plan"
[[numbers]]
number = "15550003333"
on-whatsapp = false
[[steps]]
asks = { method = "POST", path = "/call/chats.list", json = { account = "fixture", limit = 9 }, status = 200, answer = { chats = [{ name = "Ana" }] }, lacks = ["Hidden", "15550002222", "team"] }
[[steps]]
asks = { method = "POST", path = "/call/messages.query", json = { account = "fixture", text = "plan", limit = 9 }, status = 200, answer = { messages = [{ ref = { id = "m1" } }] }, lacks = ["m2", "15550002222", "after"] }
[[steps]]
asks = { method = "POST", path = "/call/messages.query", json = { account = "fixture", chat = "15550002222@s.whatsapp.net", limit = 9 }, status = 400, answer = { code = "out-of-scope" } }
[[steps]]
asks = { method = "POST", path = "/call/chats.get", json = { chat = { account = "fixture", chat = "team@g.us" } }, status = 400, answer = { code = "out-of-scope" } }
# As one that is not there.
[[steps]]
asks = { method = "POST", path = "/call/chats.contact", json = { account = "fixture", id = "15550002222@s.whatsapp.net" }, status = 400, answer = { code = "not-found" } }
[[steps]]
asks = { method = "POST", path = "/call/chats.contact", json = { account = "fixture", id = "15550009999@s.whatsapp.net" }, status = 400, answer = { code = "not-found" } }
[[steps]]
asks = { method = "POST", path = "/call/manage.mark-read", json = { account = "fixture", chat = "team@g.us" }, status = 400, answer = { code = "out-of-scope" } }
[[steps]]
asks = { method = "POST", path = "/call/manage.mark-read", json = { account = "fixture", chat = "nobody@g.us" }, status = 400, answer = { code = "out-of-scope" } }
"#,
    )
    .unwrap();
}

/// The same questions of a number that is hidden and of one that is nobody's.
#[test]
fn a_hidden_number_is_nobodys() {
    for to in ["+15550002222", "+15550003333"] {
        let story = r#"
[[chats]]
id = "15550002222"
locked = true
[[numbers]]
number = "15550003333"
on-whatsapp = false
[[steps]]
asks = { method = "POST", path = "/call/chats.lookup-phone", json = { account = "fixture", to = "NUMBER", ask = true }, status = 200, answer = "\"on-whatsapp\":false", lacks = ["@"] }
[[steps]]
asks = { method = "POST", path = "/send", text = "t DIGITS@s.whatsapp.net", status = 200, answer = { parts = [{ state = "failed", error = { code = "not-on-whatsapp" } }] } }
[[steps]]
asks = { method = "POST", path = "/call/outbox.status", json = { account = "fixture", client-token = "t" }, status = 200, answer = { state = "ended" } }
[[steps]]
outgoing = []
"#;
        let digits = to.trim_start_matches('+');
        let story = story.replace("NUMBER", to).replace("DIGITS", digits);
        play(DOOR, &story).unwrap();
    }
}

#[test]
fn a_chat_list_comes_in_pages_and_a_chat_is_marked_read() {
    play(
        DOOR,
        r#"
[[chats]]
id = "ana"
[[chats]]
id = "bia"
[[chats]]
id = "eva"
[[messages]]
id = "m1"
chat = "bia"
text = "one"
[[steps]]
arrives = { id = "m2", chat = "bia", text = "two" }
[[steps]]
unread = { chat = "bia", count = 1 }
[[steps]]
asks = { method = "POST", path = "/call/chats.list", json = { account = "fixture", limit = 2 }, status = 200, answer = { chats = [{ name = "bia", unread = 1 }] }, keep = { more = "after", first = "chats.0.chat.chat", second = "chats.1.chat.chat" } }
[[steps]]
asks = { method = "POST", path = "/call/chats.list", json = { account = "fixture", limit = 2, after = "{more}" }, status = 200, lacks = ["bia", "after", "{second}"] }
[[steps]]
asks = { method = "POST", path = "/call/messages.query", json = { account = "fixture", chat = "{first}", limit = 1 }, status = 200, answer = { messages = [{ ref = { id = "m2" } }] }, keep = { older = "after" } }
[[steps]]
asks = { method = "POST", path = "/call/messages.query", json = { account = "fixture", chat = "{first}", limit = 5, after = "{older}" }, status = 200, answer = { messages = [{ ref = { id = "m1" } }] }, lacks = ["m2", "after"] }
[[steps]]
asks = { method = "POST", path = "/call/manage.mark-read", json = { account = "fixture", chat = "{first}" }, status = 200, answer = { unread = 0 } }
[[steps]]
unread = { chat = "bia", count = 0 }
[[steps]]
asks = { method = "POST", path = "/call/messages.query", json = { account = "fixture", limit = 201 }, status = 400, answer = { code = "invalid-params" } }
"#,
    )
    .unwrap();
}

#[test]
fn a_plugin_cannot_change_who_reaches_it_nor_open_what_is_not_granted() {
    play(
        DOOR,
        r#"
[[files]]
path = "a.txt"
text = "numbers"
[[steps]]
asks = { method = "POST", path = "/call/store.set-setting", json = { key = "@listener/door", value = { on = true, address = "0.0.0.0" } }, status = 400 }
[[steps]]
asks = { method = "POST", path = "/call/store.set-setting", json = { key = "@doors", value = { despite-lock = true } }, status = 400 }
[[steps]]
asks = { method = "POST", path = "/call/store.set-setting", json = { key = "folders", value = { also = ["/"] } }, status = 400, answer = { code = "capability-denied" } }
[[steps]]
asks = { method = "POST", path = "/call/files.open", json = { path = "{files}/a.txt" }, status = 200, answer = { name = "a.txt", size = 7 } }
[[steps]]
asks = { method = "POST", path = "/call/files.open", json = { path = "{files}/../app.db" }, status = 400, answer = { code = "out-of-scope" } }
"#,
    )
    .unwrap();
}

#[test]
fn who_waits_for_a_send_hears_when_the_time_is_up() {
    play(
        DOOR,
        r#"
[[chats]]
id = "ana"
[[steps]]
paces = "pause"
[[steps]]
asks = { method = "POST", path = "/send", text = "t ana@s.whatsapp.net", id = "a", open = true }
[[steps]]
pace = { chat = "ana", blocked-by = "paused" }
[[steps]]
passes = { minutes = 3 }
[[steps]]
answered = { id = "a", status = 504, answer = { parts = [{ state = "waiting" }] } }
# Nobody waits for it any more.
[[steps]]
tickets = { waiting = 0 }
"#,
    )
    .unwrap();
}

/// Two sends wait for the pace, and both who asked for them leave. The one in
/// the name of its request goes with it; the other was only queued by it.
#[test]
fn what_waits_in_the_name_of_who_left_never_leaves() {
    play(
        DOOR,
        r#"
[[chats]]
id = "ana"
[[chats]]
id = "bia"
[[steps]]
paces = "pause"
[[steps]]
asks = { method = "POST", path = "/send", text = "waits ana@s.whatsapp.net", id = "a", open = true }
[[steps]]
pace = { chat = "ana", blocked-by = "paused" }
[[steps]]
asks = { method = "POST", path = "/send?free", text = "queued bia@s.whatsapp.net", id = "b", open = true }
[[steps]]
pace = { chat = "bia", blocked-by = "paused" }
[[steps]]
hangs-up = "a"
[[steps]]
hangs-up = "b"
[[steps]]
tickets = { waiting = 1, parked = 0 }
[[steps]]
paces = "unpause"
[[steps]]
pace = { chat = "bia", blocked-by = "no-history" }
[[steps]]
passes = { minutes = 30 }
[[steps]]
outgoing = [{ chat = "bia", state = "sent" }]
[[steps]]
tickets = { waiting = 0, parked = 0 }
[[steps]]
asks = { method = "POST", path = "/call/outbox.status", json = { account = "fixture", client-token = "waits" }, status = 200, answer = { parts = [{ state = "cancelled" }] } }
"#,
    )
    .unwrap();
}

#[test]
fn a_command_reads_and_writes_as_it_goes_and_ends_with_its_code() {
    play(
        DOOR,
        r#"
[[accounts]]
id = "fixture"
[[accounts]]
id = "2"
[[chats]]
id = "ana"
[[steps]]
runs = { command = "door", input = ["one", "two"], output = ["ONE", "TWO"] }
[[steps]]
runs = { command = "--door", input = [], output = [], exit = 3, error = "Nothing was said" }
[[steps]]
runs = { command = "door", args = { send = ["hi"] }, output = [{ parts = [{ state = "sent" }] }] }
[[steps]]
outgoing = [{ chat = "ana", text = "hi", state = "sent" }]
"#,
    )
    .unwrap();
    let locked = r#"
[[steps]]
locks = true
[[steps]]
runs = { command = "door", input = ["one"], output = ["ONE"] }
"#;
    play(DOOR, locked).unwrap_err();
}

/// A story with the plugin on and its listener at a port of its own.
struct Open {
    story: Story,
    at: SocketAddr,
    token: String,
    _folder: tempfile::TempDir,
}

const LISTENER: &str = "door";

impl Open {
    fn new(steps: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let wasm = Arc::new(Wasm::new(folder.path().join("compiled")));
        let (plugin, settings) = unpack(folder.path(), DOOR).unwrap();
        let script = script::parse(steps).unwrap();
        let mut story = Story::new(folder.path(), plugin, settings, wasm, &script).unwrap();
        story.tell(&script).unwrap();
        let mut open = Self {
            story,
            at: (std::net::Ipv4Addr::LOCALHOST, 0).into(),
            token: String::new(),
            _folder: folder,
        };
        open.story.shared.keep_doors_shut(false);
        open.set(Config {
            on: true,
            port: Some(0),
            ..Config::default()
        });
        open
    }

    fn set(&mut self, config: Config) {
        let shared = Arc::clone(&self.story.shared);
        let plugin = self.story.plugin.clone();
        shared.set_door(&plugin, LISTENER, config);
        let mut is = State::Starting;
        self.story
            .until(PATIENCE, "it was not opened", |_| {
                is = shared.door_state(&plugin, LISTENER);
                Ok(is != State::Starting)
            })
            .unwrap();
        let State::Listening(at) = is else {
            panic!("{is:?}");
        };
        self.at = at;
        self.token = shared
            .door_token(&plugin, LISTENER)
            .map(|token| token.to_string())
            .unwrap_or_default();
    }

    fn turns(&mut self, on: bool) {
        let plugin = self.story.plugin.clone();
        let files = self.story.shared.files();
        files.run(move |files| files.set_enabled(&plugin, on));
        self.story
            .until(START, "it did not turn", |story| Ok(story.is_on() == on))
            .unwrap();
        // What closes it comes after that.
        let (done, closed) = std::sync::mpsc::channel();
        self.story.shared.files().run(move |_| {
            let _ = done.send(());
        });
        let wait = |_: &mut Story| Ok(closed.try_recv().is_ok());
        self.story.until(PATIENCE, "it stayed", wait).unwrap();
    }

    fn ask(&self, head: &str, body: &str) -> TcpStream {
        let mut stream = TcpStream::connect(self.at).unwrap();
        let (at, length) = (self.at, body.len());
        let token = &self.token;
        write!(
            stream,
            "{head} HTTP/1.1\r\nhost: {at}\r\nauthorization: Bearer {token}\r\n\
             content-length: {length}\r\nconnection: close\r\n\r\n{body}"
        )
        .unwrap();
        stream
    }

    /// What is answered, while the worker goes on.
    fn answer(&mut self, mut stream: TcpStream) -> String {
        let reading = std::thread::spawn(move || {
            let mut all = String::new();
            let _ = stream.read_to_string(&mut all);
            all
        });
        let wait = |_: &mut Story| Ok(reading.is_finished());
        self.story.until(PATIENCE, "nobody answered", wait).unwrap();
        reading.join().unwrap()
    }

    /// The first line of what is answered on a connection that stays.
    fn status_of(&mut self, stream: &TcpStream) -> String {
        let stream = stream.try_clone().unwrap();
        let reading = std::thread::spawn(move || {
            let mut line = String::new();
            let mut stream = std::io::BufReader::new(stream);
            let _ = std::io::BufRead::read_line(&mut stream, &mut line);
            line
        });
        let wait = |_: &mut Story| Ok(reading.is_finished());
        self.story.until(PATIENCE, "nobody answered", wait).unwrap();
        reading.join().unwrap()
    }

    fn noted(&mut self, key: &str, wanted: Value) {
        let at = RecordRef {
            account: None,
            owner: Owner::None(NoOwner::None),
            key: key.to_owned(),
        };
        let mut found = None;
        let same = |story: &mut Story| {
            found = story.record(at.clone())?;
            Ok(found.as_ref() == Some(&wanted))
        };
        let done = self.story.until(PATIENCE, "", same);
        assert!(done.is_ok(), "{key} is {found:?}, not {wanted}");
    }
}

const QUIET_STORY: &str = "steps = []";

#[test]
fn a_listener_opens_for_the_token_it_makes_and_closes_at_once() {
    let mut open = Open::new(QUIET_STORY);
    assert!(open.at.ip().is_loopback(), "until the user says otherwise");
    assert!(open.token.len() >= 32);
    let stream = open.ask("POST /echo?a=b", "hello");
    let said = open.answer(stream);
    assert!(said.starts_with("HTTP/1.1 200"), "{said}");
    assert!(said.contains(r#""body":"hello""#), "{said}");
    assert!(!said.contains(&open.token), "the plugin never sees it");
    assert!(!said.to_lowercase().contains("bearer"), "{said}");

    // A new token ends the old one, without closing.
    let (old, at) = (open.token.clone(), open.at);
    let shared = Arc::clone(&open.story.shared);
    let plugin = open.story.plugin.clone();
    shared.renew_door_token(&plugin, LISTENER);
    let renewed = |_: &mut Story| {
        let now = shared.door_token(&plugin, LISTENER);
        Ok(now.is_some_and(|now| *now != old))
    };
    open.story.until(PATIENCE, "it stayed", renewed).unwrap();
    let stream = open.ask("GET /echo", "");
    assert!(open.answer(stream).starts_with("HTTP/1.1 401"));
    open.token = shared.door_token(&plugin, LISTENER).unwrap().to_string();
    let stream = open.ask("GET /echo", "");
    assert!(open.answer(stream).starts_with("HTTP/1.1 200"));
    assert_eq!(open.at, at);

    // It closes with the plugin.
    open.turns(false);
    assert!(TcpStream::connect(at).is_err());
    open.turns(true);

    // The token is kept, and the address is free again.
    let token = open.token.clone();
    open.set(Config {
        on: true,
        port: Some(at.port()),
        ..Config::default()
    });
    assert_eq!((open.at, &open.token), (at, &token));
    open.story.close();
    assert!(TcpStream::connect(at).is_err(), "nor after Parlo closed");
}

#[test]
fn a_taken_port_is_said_and_without_a_token_only_this_computer_gets_in() {
    let mut open = Open::new(QUIET_STORY);
    let other = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let shared = Arc::clone(&open.story.shared);
    let plugin = open.story.plugin.clone();
    let taken = Config {
        on: true,
        port: Some(other.local_addr().unwrap().port()),
        ..Config::default()
    };
    shared.set_door(&plugin, LISTENER, taken);
    let failed = |_: &mut Story| {
        let state = shared.door_state(&plugin, LISTENER);
        Ok(state == State::Failed(Fault::Taken))
    };
    open.story
        .until(PATIENCE, "it is not said", failed)
        .unwrap();

    let without = Config {
        on: true,
        port: Some(0),
        without_token: true,
        ..Config::default()
    };
    open.set(without.clone());
    assert!(open.token.is_empty());
    let stream = open.ask("GET /echo", "");
    assert!(open.answer(stream).starts_with("HTTP/1.1 200"));
    // The other checks stay.
    let mut stream = TcpStream::connect(open.at).unwrap();
    write!(
        stream,
        "GET /echo HTTP/1.1\r\nhost: evil.example\r\nconnection: close\r\n\r\n"
    )
    .unwrap();
    assert!(open.answer(stream).starts_with("HTTP/1.1 403"));

    let live = shared.live(&plugin).unwrap();
    let listener = &live.manifest.listeners[0];
    let wide = Config {
        address: std::net::Ipv4Addr::UNSPECIFIED.into(),
        ..without.clone()
    };
    assert!(without.is_waived(listener));
    assert!(!wide.is_waived(listener), "others reach that one");
    let strict = super::super::super::manifest::doors::Listener {
        waivable: false,
        ..listener.clone()
    };
    assert!(!without.is_waived(&strict));
}

#[test]
fn a_connection_that_ends_takes_back_the_send_that_waits() {
    let mut open = Open::new(
        r#"
[[chats]]
id = "ana"
[[steps]]
paces = "pause"
"#,
    );
    let stream = open.ask("POST /send", "t ana@s.whatsapp.net");
    open.noted("accepted", json!(true));
    assert!(open.story.home.gate.has_sends());
    drop(stream);
    let taken_back = |story: &mut Story| Ok(!story.home.gate.has_sends());
    open.story
        .until(PATIENCE, "it waits still", taken_back)
        .unwrap();
    open.story.paces(sends::Paces::Unpause).unwrap();
    open.story.rest(PATIENCE).unwrap();
    assert!(open.story.outgoing.is_empty());
    assert!(!open.story.home.gate.has_sends());

    // Half a body is never taken for a whole one.
    let mut stream = TcpStream::connect(open.at).unwrap();
    let (at, token) = (open.at, open.token.clone());
    write!(
        stream,
        "POST /send HTTP/1.1\r\nhost: {at}\r\nauthorization: Bearer {token}\r\n\
         content-length: 40\r\n\r\nhalf ana@s.whatsapp.net"
    )
    .unwrap();
    drop(stream);
    // After it, so it was dealt with.
    let stream = open.ask("POST /send", "whole ana@s.whatsapp.net");
    assert!(open.answer(stream).starts_with("HTTP/1.1 200"));
    open.story.rest(PATIENCE).unwrap();
    assert_eq!(open.story.outgoing.len(), 1);
}

impl Open {
    fn raw(&self, request: &str) -> TcpStream {
        let mut stream = TcpStream::connect(self.at).unwrap();
        let request = request.replace("HOST", &self.at.to_string());
        let request = request.replace("TOKEN", &self.token);
        stream.write_all(request.as_bytes()).unwrap();
        stream
    }

    /// Whether the other end is closed before long.
    fn ends(&mut self, mut stream: TcpStream) -> bool {
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(20)))
            .unwrap();
        let reading = std::thread::spawn(move || {
            let mut all = Vec::new();
            stream.read_to_end(&mut all).is_ok()
        });
        let wait = |_: &mut Story| Ok(reading.is_finished());
        self.story.until(PATIENCE, "it stays", wait).unwrap();
        reading.join().unwrap()
    }
}

/// A client whose network went says nothing of it, and would keep its place for
/// ever.
#[test]
fn who_stops_in_the_middle_gives_up_their_place() {
    let mut open = Open::new(QUIET_STORY);
    let half = "POST /echo HTTP/1.1\r\nhost: HOST\r\nauthorization: Bearer TOKEN\r\n\
        content-length: 40\r\n\r\nhalf";
    let stream = open.raw(half);
    assert!(open.ends(stream));
}

/// Whoever reaches the port and says nothing would else shut out the programs
/// that have the token.
#[test]
fn silent_connections_keep_nobody_with_the_token_out() {
    let mut open = Open::new(QUIET_STORY);
    let patience = Some(std::time::Duration::from_secs(10));
    // One that was let in stays, however many come after it.
    let first = "GET /echo HTTP/1.1\r\nhost: HOST\r\nauthorization: Bearer TOKEN\r\n\r\n";
    let mut let_in = open.raw(first);
    let_in.set_read_timeout(patience).unwrap();
    let status = open.status_of(&let_in);
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");

    let silent: Vec<_> = (0..300)
        .map(|_| TcpStream::connect(open.at).unwrap())
        .collect();
    let stream = open.ask("GET /echo", "");
    stream.set_read_timeout(patience).unwrap();
    assert!(open.answer(stream).starts_with("HTTP/1.1 200"));

    let (at, token) = (open.at, open.token.clone());
    write!(
        let_in,
        "GET /echo HTTP/1.1\r\nhost: {at}\r\nauthorization: Bearer {token}\r\nconnection: close\r\n\r\n"
    )
    .unwrap();
    assert!(open.answer(let_in).contains("HTTP/1.1 200"));
    drop(silent);
}

/// The switch says "every program on this computer", and a site is none.
#[test]
fn without_a_token_no_page_gets_in() {
    let mut open = Open::new(QUIET_STORY);
    let listed = {
        let live = open.story.shared.live(&open.story.plugin).unwrap();
        live.manifest.listeners[0]
            .origins
            .first()
            .cloned()
            .expect("the fixture lists a site")
    };
    let from = |origin: &str| {
        format!(
            "GET /echo HTTP/1.1\r\nhost: HOST\r\norigin: {origin}\r\n\
             authorization: Bearer TOKEN\r\nconnection: close\r\n\r\n"
        )
    };
    let stream = open.raw(&from(&listed));
    assert!(open.answer(stream).starts_with("HTTP/1.1 200"));
    open.set(Config {
        on: true,
        port: Some(0),
        without_token: true,
        ..Config::default()
    });
    let stream = open.raw(&from(&listed));
    let said = open.answer(stream);
    assert!(said.starts_with("HTTP/1.1 403"), "{said}");
    assert!(!said.to_lowercase().contains("access-control"), "{said}");
    for (site, wanted) in [
        ("cross-site", "403"),
        ("same-site", "403"),
        ("none", "200"),
        ("same-origin", "200"),
    ] {
        let stream = open.raw(&format!(
            "GET /echo HTTP/1.1\r\nhost: HOST\r\nsec-fetch-site: {site}\r\n\
             connection: close\r\n\r\n"
        ));
        let said = open.answer(stream);
        assert!(
            said.starts_with(&format!("HTTP/1.1 {wanted}")),
            "{site}: {said}"
        );
    }
}

/// The place of a page counts nothing: not what is in chats the plugin may not
/// see, nor what was deleted.
#[test]
fn the_end_of_a_page_says_nothing_of_what_lies_between() {
    let story = |between: &str| {
        let steps = r#"
[[chats]]
id = "ana"
[[chats]]
id = "bia"
locked = true
[[messages]]
id = "m1"
chat = "ana"
text = "one"
BETWEEN
[[messages]]
id = "m2"
chat = "ana"
text = "two"
"#;
        let mut open = Open::new(&format!(
            "steps = []\n{}",
            steps.replace("BETWEEN", between)
        ));
        let asks = json!({"account": "fixture", "limit": 1}).to_string();
        let stream = open.ask("POST /call/messages.query", &asks);
        let said = open.answer(stream);
        let body = said.split("\r\n\r\n").nth(1).unwrap().to_owned();
        let page: Value = serde_json::from_str(&body).unwrap();
        page["after"].as_str().expect("there is another").to_owned()
    };
    let hidden = "[[messages]]\nid = \"h\"\nchat = \"bia\"\ntext = \"hidden\"\n";
    let place = |after: &str| {
        let after: Value = serde_json::from_str(after).unwrap();
        let after = after.as_array().unwrap().clone();
        after[1..].to_vec()
    };
    assert_eq!(place(&story("")), place(&story(hidden)));
}

/// A listener the user left closed opens for them alone, and on this computer.
#[test]
fn an_address_that_was_closed_opens_when_the_user_says_so() {
    let mut open = Open::new(QUIET_STORY);
    let shared = Arc::clone(&open.story.shared);
    let plugin = open.story.plugin.clone();
    let port = open.at.port();
    let left = Config {
        on: false,
        address: std::net::Ipv4Addr::UNSPECIFIED.into(),
        port: Some(port),
        without_token: false,
    };
    let is = |open: &mut Open, wanted: State| {
        let same = |_: &mut Story| Ok(shared.door_state(&plugin, LISTENER) == wanted);
        open.story.until(PATIENCE, "it is not so", same).unwrap();
    };
    shared.set_door(&plugin, LISTENER, left);
    is(&mut open, State::Closed(Closed::AsBefore));
    assert!(TcpStream::connect(open.at).is_err());
    shared.open_door_again(&plugin, LISTENER);
    let at = open.at;
    is(&mut open, State::Listening(at));
    let config = shared.door_config(&plugin, LISTENER).unwrap();
    assert!(config.on && config.address.is_loopback() && config.port == Some(port));

    // What nobody can read opens nothing, and the user can make it anew.
    let of = plugin.clone();
    shared.files().run(move |files| {
        files.set_setting(&of, "@listener/door", json!("no address"));
        files.settle_doors();
    });
    is(&mut open, State::Closed(Closed::Damaged));
    assert!(TcpStream::connect(at).is_err());
    shared.open_door_again(&plugin, LISTENER);
    let opens = |_: &mut Story| {
        let state = shared.door_state(&plugin, LISTENER);
        Ok(!matches!(state, State::Closed(_)))
    };
    open.story
        .until(PATIENCE, "it stays closed", opens)
        .unwrap();
}
