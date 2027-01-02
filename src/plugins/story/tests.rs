use super::*;

mod doors;

const SAMPLE: &[u8] =
    include_bytes!("../../../tests/fixtures/plugins/parlo.sample-0.0.1.parlo-plugin");
const PILOT: &[u8] =
    include_bytes!("../../../tests/fixtures/plugins/parlo.remote-transcription-0.0.1.parlo-plugin");

const TRANSLATION: &[u8] =
    include_bytes!("../../../tests/fixtures/plugins/parlo.translation-0.0.1.parlo-plugin");
const TONE: &[u8] =
    include_bytes!("../../../tests/fixtures/plugins/parlo.tone-guard-0.0.1.parlo-plugin");

/// `plugins/sdk/tests/ears`: listens to calls, and tries what it must not get.
const EARS: &[u8] =
    include_bytes!("../../../tests/fixtures/plugins/example.ears-0.0.1.parlo-plugin");

fn play(package: &[u8], text: &str) -> Result<(), String> {
    let compiled = tempfile::tempdir().unwrap();
    let wasm = Arc::new(Wasm::new(compiled.path().to_owned()));
    run(package, &[], &script::parse(text).unwrap(), &wasm)
}

#[test]
fn the_sample_counts_through_a_trap_and_a_close() {
    play(
        SAMPLE,
        r#"
about = "A click shows the number"
[[messages]]
id = "m1"
text = "Hello"
[[steps]]
band = { message = "m1", lines = [] }
[[steps]]
menu = { message = "m1", items = ["Count a click"] }
[[steps]]
click = { message = "m1", label = "Count a click" }
[[steps]]
band = { message = "m1", lines = ["Clicks on this message: 1"] }
[[steps]]
restart = "trap"
[[steps]]
click = { message = "m1", label = "Count a click" }
[[steps]]
band = { message = "m1", lines = ["Clicks on this message: 2"] }
[[steps]]
restart = "close"
[[steps]]
band = { message = "m1", lines = ["Clicks on this message: 2"] }
[[steps]]
record = { message = "m1", key = "clicks", value = 2 }
"#,
    )
    .unwrap();
}

#[test]
fn a_locked_chat_offers_nothing() {
    play(
        SAMPLE,
        r#"
[[chats]]
id = "ana"
locked = true
[[messages]]
id = "m1"
[[steps]]
menu = { message = "m1", items = [] }
"#,
    )
    .unwrap();
}

#[test]
fn a_chat_the_phone_locks_offers_nothing_until_it_is_unlocked() {
    play(
        SAMPLE,
        r#"
[[chats]]
id = "ana"
lid = "99999"
[[messages]]
id = "m1"
[[steps]]
menu = { message = "m1", items = ["Count a click"] }
[[steps]]
hides = { chat = "ana" }
[[steps]]
menu = { message = "m1", items = [] }
[[steps]]
hides = { chat = "ana", locked = false }
[[steps]]
menu = { message = "m1", items = ["Count a click"] }
"#,
    )
    .unwrap();
}

#[test]
fn the_pilot_transcribes_what_arrives_and_says_what_goes_wrong() {
    play(
        PILOT,
        r#"
[settings]
provider = "test"
[[chats]]
id = "ana"
settings = { auto = true }
[[chats]]
id = "group"
kind = "group"
[[replies]]
text = "Hello"
[[replies]]
status = 429
retry-after = 20
[[steps]]
arrives = { id = "v1", kind = "audio" }
[[steps]]
band = { message = "v1", lines = ["Transcription", "Hello"] }
[[steps]]
arrives = { id = "v2", kind = "audio", chat = "group" }
[[steps]]
requests = 1
[[steps]]
set = { key = "auto", value = true, chat = "group" }
[[steps]]
click = { message = "v2", label = "Transcribe" }
[[steps]]
band = { message = "v2", lines = ["Transcription", "The provider asks to wait 20 s before trying again.", "[Try again]"] }
[[steps]]
arrives = { id = "v3", kind = "audio", missing = true }
[[steps]]
band = { message = "v3", lines = ["Transcription", "Could not download the voice message", "[Try again]"] }
[[steps]]
arrives = { id = "p1", kind = "image", text = "A picture" }
[[steps]]
band = { message = "p1", lines = [] }
[[steps]]
requests = 2
"#,
    )
    .unwrap();
}

#[test]
fn a_story_that_is_not_true_says_which_step_and_what_was_found() {
    let why = play(
        SAMPLE,
        r#"
[[messages]]
id = "m1"
[[steps]]
click = { message = "m1", label = "Count a click" }
[[steps]]
record = { message = "m1", key = "clicks", value = 7 }
"#,
    )
    .unwrap_err();
    assert!(
        why.starts_with("step 2, record: expected 7, found 1"),
        "{why}"
    );
}

#[test]
fn every_kind_of_message_can_be_there() {
    let mut text = String::new();
    for kind in ["text", "audio", "image", "video", "document", "sticker"] {
        text.push_str(&format!("[[messages]]\nid = {kind:?}\nkind = {kind:?}\n"));
    }
    text.push_str("[[steps]]\nmenu = { message = \"sticker\", items = [\"Count a click\"] }\n");
    play(SAMPLE, &text).unwrap();
}

#[test]
fn a_script_with_a_mistake_is_not_run() {
    for (text, says) in [
        ("steps = []\nstep = 1", "unknown field"),
        ("[[steps]]\nclick = { label = \"a\" }", "a click is on"),
        (
            "[[steps]]\nband = { message = \"no\", lines = [] }",
            "no message",
        ),
        (
            "[[steps]]\nset = { key = \"a\", value = 1, chat = \"no\" }",
            "no chat",
        ),
        ("[[steps]]\nrestart = \"now\"", "unknown variant"),
        (
            "[[steps]]\nrestart = { how = \"close\", afetr = \"store.batch\" }",
            "unknown field `afetr`",
        ),
        (
            "[[messages]]\nid = \"a\"\n[[steps]]\narrives = { id = \"a\" }",
            "twice",
        ),
    ] {
        let why = script::parse(text).unwrap_err();
        assert!(why.contains(says), "{text}: {why}");
    }
}

fn packed(manifest: &str, wasm: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, content) in [
        ("parlo-plugin.toml", manifest.as_bytes()),
        ("plugin.wasm", wasm),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(content).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

const HEAD: &str = r#"
manifest = 1
id = "example.skew"
name = "Skew"
version = "1.0.0"
description = "Is of another time"
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[contributes.message-menu]]
id = "menu"
"#;

const MENU: &str = r#"
[[messages]]
id = "m1"
[[steps]]
menu = { message = "m1", items = ["From afar"] }
"#;

/// M14, on this host: what it lacks is said not to be there, and the plugin
/// goes on without.
#[test]
fn a_plugin_built_for_a_newer_parlo_runs() {
    let manifest = format!(
        "{HEAD}\n[[contributes.sky-band]]\nid = \"sky\"\noptional = true\n\
         [[events]]\nevent = \"sky.fell\"\noptional = true\n"
    );
    let wasm = wat::parse_str(include_str!("tests/skew.wat")).unwrap();
    play(&packed(&manifest, &wasm), MENU).unwrap();

    // Without `optional`, whoever installs it is told instead.
    let needs = manifest.replacen("optional = true", "", 1);
    let refused = manifest::unpack(&packed(&needs, &wasm), manifest::Source::Development);
    assert!(refused.is_err());
}

/// The reverse: it imports only what it knew, and hears of what is new in the
/// deliveries.
#[test]
fn a_plugin_built_for_an_older_parlo_runs() {
    let older: String = include_str!("tests/skew.wat")
        .lines()
        .filter(|line| !line.ends_with(";; newer"))
        .map(|line| format!("{line}\n").replace("@0.1.9", "@0.1.0"))
        .collect();
    let wasm = wat::parse_str(older).unwrap();
    play(&packed(HEAD, &wasm), MENU).unwrap();
}

/// The reference is made from these comments ([S5] of the design).
#[test]
fn every_function_of_the_contract_names_its_capability() {
    let wit = include_str!("../../../plugins/sdk/wit/plugin.wit");
    let package = format!("package parlo:plugin@{};", manifest::API);
    let named = wit.lines().any(|line| line == package);
    assert!(named, "this Parlo has another API");
    let mut comment = String::new();
    let mut functions = 0;
    let mut in_interface = false;
    for line in wit.lines().map(str::trim) {
        if line.starts_with("interface ") {
            in_interface = true;
        } else if line.starts_with("world ") {
            in_interface = false;
        } else if let Some(text) = line.strip_prefix("///") {
            comment.push_str(text);
        } else {
            if in_interface && line.contains("func(") {
                functions += 1;
                assert!(comment.contains("Capability:"), "{line}");
            }
            comment.clear();
        }
    }
    // `host.has` and `host.log` beside the others, and drafts this Parlo may
    // lack.
    assert!(functions >= super::super::runtime::Function::ALL.len() + 2);
}

#[test]
fn a_text_waits_for_its_translation_on_its_card() {
    play(
        TRANSLATION,
        r#"
[settings]
enabled = true
provider = "test"
my-language = "Portuguese"
[[chats]]
id = "ada"
settings = { auto = true, contact-language = "English" }
[[replies]]
text = "good morning"
[[steps]]
spot = { at = "composer-band", lines = ["Automatic translation: you write in Portuguese, they read English", "[Turn off automatic translation]"] }
[[steps]]
send = { id = "s1", text = "bom dia" }
[[steps]]
sent = []
[[steps]]
card = { text = "bom dia", findings = [], lines = ["Translation to English, not sent yet", "good morning", "[Send original]", "[Send translation]"] }
[[steps]]
restart = "close"
[[steps]]
press = { label = "Send translation" }
[[steps]]
sent = ["good morning"]
[[steps]]
card = { gone = true }
[[steps]]
band = { message = "s1", lines = ["Translated to Portuguese", "bom dia"] }
[[steps]]
click = { at = "composer-band", label = "Turn off automatic translation" }
[[steps]]
spot = { at = "composer-band", lines = [] }
[[steps]]
send = { id = "s2", text = "tchau" }
[[steps]]
sent = ["good morning", "tchau"]
"#,
    )
    .unwrap();
}

#[test]
fn a_text_the_guard_stops_goes_with_its_answer_or_back() {
    let questions = r#"{"questions": {"complies": {"type": "noul", "instructions": "Is it kind?", "criteria": {"true": "Kind", "false": "Rude"}}}, "pass": {"complies": true}}"#;
    let judged = |probability: f64| {
        format!(
            r#"{{"answers": {{"complies": {{"type": "noul", "noul": {probability}, "confidence": 0.9}}}}}}"#
        )
    };
    let (rude, kind) = (judged(0.03), judged(0.95));
    let story = r#"
[settings]
enabled = true
provider = "test"
allow-send-anyway = true
[[replies]]
text = '''QUESTIONS'''
[[replies]]
text = '''RUDE'''
[[replies]]
text = '''KIND'''
[[replies]]
text = '''RUDE'''
[[steps]]
click = { at = "settings-band", label = "Save", values = { scenario = "Always kind" } }
[[steps]]
requests = 1
[[steps]]
send = { id = "s1", text = "you fool" }
[[steps]]
card = { text = "you fool" }
[[steps]]
press = { label = "Send", answers = ["Send anyway"] }
[[steps]]
sent = ["you fool"]
[[steps]]
send = { id = "s2", text = "thank you" }
[[steps]]
sent = ["you fool", "thank you"]
[[steps]]
send = { id = "s3", text = "fool again" }
[[steps]]
press = { label = "Edit" }
[[steps]]
box = "fool again"
[[steps]]
sent = ["you fool", "thank you"]
"#;
    let story = story
        .replace("QUESTIONS", questions)
        .replace("RUDE", &rude)
        .replace("KIND", &kind);
    play(TONE, &story).unwrap();
}

#[test]
fn an_edit_is_translated_and_a_cleared_chat_takes_its_held_text() {
    play(
        TRANSLATION,
        r#"
[settings]
enabled = true
provider = "test"
my-language = "Portuguese"
preview = false
[[chats]]
id = "ada"
settings = { auto = true, contact-language = "English" }
[[messages]]
id = "ours"
text = "hello"
from-me = true
[[replies]]
text = "good evening"
[[replies]]
status = 503
[[steps]]
edit = { message = "ours", text = "boa noite" }
[[steps]]
sent = ["good evening"]
[[steps]]
band = { message = "ours", lines = ["Translated to Portuguese", "boa noite"] }
[[steps]]
send = { id = "s1", text = "bom dia" }
[[steps]]
card = { text = "bom dia", lines = ["Translation failed, nothing was sent", "The provider answered HTTP 503 for google/gemma-4-26b-a4b-it", "[Send original]", "[Send translation]", "[Try again]"] }
[[steps]]
clear = {}
[[steps]]
card = { gone = true }
[[steps]]
sent = ["good evening"]
"#,
    )
    .unwrap();
}

#[test]
fn messages_change_in_two_accounts_and_time_passes() {
    play(
        SAMPLE,
        r#"
[[accounts]]
id = "1"
[[accounts]]
id = "2"
[[chats]]
id = "ana"
account = "1"
[[chats]]
id = "bob"
account = "2"
[[messages]]
id = "m1"
text = "one"
[[messages]]
id = "m2"
chat = "bob"
kind = "document"
text = "the menu"
content = { name = "report.pdf", size = 2048 }
[[steps]]
click = { message = "m2", label = "Count a click" }
[[steps]]
record = { message = "m2", key = "clicks", value = 1 }
[[steps]]
record = { message = "m1", key = "clicks" }
[[steps]]
changes = { message = "m1", text = "two" }
[[steps]]
passes = { days = 2, hours = 1 }
[[steps]]
restart = { how = "close", after = "store.batch" }
[[steps]]
click = { message = "m1", label = "Count a click" }
[[steps]]
record = { message = "m1", key = "clicks", value = 1 }
[[steps]]
deletes = { message = "m1" }
[[steps]]
revokes = { message = "m2" }
[[steps]]
menu = { message = "m2", items = ["Count a click"] }
"#,
    )
    .unwrap();
}

#[test]
fn what_a_story_cannot_mean_is_refused() {
    for (text, says) in [
        (
            "[[accounts]]\nid = \"a\"\n[[accounts]]\nid = \"a\"",
            "comes twice",
        ),
        (
            "[[chats]]\nid = \"ana\"\naccount = \"b\"",
            "no account \"b\"",
        ),
        (
            "[[messages]]\nid = \"m\"\ncontent = { name = \"a\" }",
            "cannot have \"name\"",
        ),
        (
            "[[steps]]\nrevokes = { message = \"m\" }",
            "no message \"m\"",
        ),
    ] {
        let steps = if text.contains("[[steps]]") {
            ""
        } else {
            "steps = []\n"
        };
        let why = script::parse(&format!("{steps}{text}")).unwrap_err();
        assert!(why.contains(says), "{why}");
    }
}

#[test]
fn a_call_is_heard_written_down_and_shown_by_the_row_that_stands_for_it() {
    play(
        EARS,
        r#"
[settings]
listen = true
[[steps]]
call = { id = "c1", phase = "active", audio = true, from-me = true }
[[steps]]
spot = { at = "call-band", call = "c1", lines = ["Listening", "[Pause]"] }
[[steps]]
strip = { call = "c1", recording = true }
[[steps]]
sound = { call = "c1", side = "ours", seconds = 2 }
[[steps]]
sound = { call = "c1", side = "theirs", seconds = 3 }
[[steps]]
click = { at = "call-band", call = "c1", label = "Pause" }
[[steps]]
strip = { call = "c1", recording = false }
[[steps]]
sound = { call = "c1", side = "theirs", seconds = 5 }
[[steps]]
click = { at = "call-band", call = "c1", label = "Resume" }
[[steps]]
strip = { call = "c1", recording = true }
[[steps]]
sound = { call = "c1", side = "theirs", seconds = 1 }
[[steps]]
call = { id = "c1", phase = "ended", outcome = "answered" }
[[steps]]
spot = { at = "call-band", call = "c1", lines = [] }
[[steps]]
file = { path = "calls/*.txt", text = "ours 2 s, theirs 4 s, pauses 1" }
[[steps]]
record = { call = "c1", key = "kept", value = { size = 194400, piece = "2 s,", files = ["calls/c1.raw", "calls/c1.txt"] } }
[[steps]]
record = { call = "c1", key = "ended", value = "answered" }
[[steps]]
band = { call = "c1", lines = ["ours 2 s, theirs 4 s, pauses 1", "<audio>", "[Save a copy]", "[Open]", "[Try]"] }
[[steps]]
click = { call = "c1", label = "Save a copy" }
[[steps]]
saves = { path = "call.raw" }
[[steps]]
record = { call = "c1", key = "saved", value = true }
[[steps]]
click = { call = "c1", label = "Try" }
[[steps]]
record = { call = "c1", key = "tried", value = { out = "invalid-params", whole = "out-of-scope", again = "exists", on = "capability-denied" } }
[[steps]]
restart = "close"
[[steps]]
band = { call = "c1", lines = ["ours 2 s, theirs 4 s, pauses 1", "<audio>", "[Save a copy]", "[Open]", "[Try]"] }
"#,
    )
    .unwrap();
}

#[test]
fn no_sound_of_a_call_leaves_while_the_setting_is_off_or_the_chat_is_locked() {
    play(
        EARS,
        r#"
[[chats]]
id = "ana"
[[chats]]
id = "bia"
locked = true
[[steps]]
call = { id = "c1", phase = "active", audio = true }
[[steps]]
record = { call = "c1", key = "audio", value = false }
# Turned on during a call, it is for the next one.
[[steps]]
set = { key = "listen", value = true }
[[steps]]
sound = { call = "c1", side = "theirs", seconds = 1 }
[[steps]]
strip = { call = "c1", recording = false }
[[steps]]
call = { id = "c1", phase = "ended" }
[[steps]]
file = { path = "calls/*", exists = false }
[[steps]]
call = { id = "c2", chat = "bia", phase = "active", audio = true }
[[steps]]
sound = { call = "c2", side = "theirs", seconds = 1 }
[[steps]]
strip = { call = "c2", recording = false }
[[steps]]
record = { call = "c2", key = "audio" }
[[steps]]
call = { id = "c2", chat = "bia", phase = "ended" }
# Nobody could open the sound of one by link, so there is none.
[[steps]]
call = { id = "c3", phase = "active", audio = true, link = true }
[[steps]]
strip = { call = "c3", recording = false }
[[steps]]
call = { id = "c3", phase = "ended" }
[[steps]]
file = { path = "calls/*", exists = false }
"#,
    )
    .unwrap();
}

#[test]
fn what_was_heard_before_parlo_closed_is_on_the_disk() {
    play(
        EARS,
        r#"
[settings]
listen = true
[[steps]]
call = { id = "c1", phase = "active", audio = true }
[[steps]]
record = { call = "c1", key = "failed" }
[[steps]]
strip = { call = "c1", recording = true }
[[steps]]
sound = { call = "c1", side = "theirs", seconds = 2 }
[[steps]]
file = { path = "calls/c1.raw" }
[[steps]]
restart = "close"
[[steps]]
file = { path = "calls/c1.raw" }
# What the plugin kept of the call is there once WhatsApp's log names it.
[[steps]]
record = { call = "c1", key = "audio", value = true }
"#,
    )
    .unwrap();
}

/// An update is played with what was saved for the version before.
#[test]
fn a_story_plays_an_update_that_takes_the_plugins_switch_away() {
    let of = |id: &str, version: &str| {
        let manifest = HEAD.replace("example.skew", id).replace("1.0.0", version);
        let wasm = wat::parse_str(include_str!("tests/skew.wat")).unwrap();
        packed(&manifest, &wasm)
    };
    let story = |settings: &str, steps: &str| {
        format!("updates-from = \"0.1.0\"\n[settings]\n{settings}\n{steps}")
    };
    let is = |is: &str| format!("[[steps]]\nplugin = \"{is}\"\n");
    let gone = of("parlo.status-check", "0.1.1");
    for (settings, then) in [
        ("checking = true", "on"),
        ("checking = false", "off"),
        ("", "off"),
    ] {
        play(&gone, &story(settings, &is(then))).unwrap();
    }
    assert!(play(&gone, &story("", &is("on"))).is_err());

    let hold =
        |value: &str| format!("[[steps]]\nsetting = {{ key = \"hold\", value = {value} }}\n");
    let stays = of("parlo.undo-send", "0.1.1");
    for (settings, then) in [
        ("hold = true", "true"),
        ("hold = false", "false"),
        ("", "false"),
    ] {
        play(&stays, &story(settings, &(is("on") + &hold(then)))).unwrap();
    }
}
