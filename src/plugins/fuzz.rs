//! Throws damaged input at everything that reads what a plugin or its package
//! says. cargo-fuzz does not run on Windows, where Parlo is developed, so the
//! damage is seeded and part of the ordinary tests. `FUZZ_ROUNDS` runs it for
//! longer, `FUZZ_SEED` somewhere else.
//!
//! What must hold: an answer or an error, never a panic, and soon.

use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::json;

use super::manifest::{self, Source};
use super::runtime::read_for_fuzzing;
use super::types;
use super::ui::Anchor;
use super::ui::tree;

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, most: usize) -> usize {
        usize::try_from(self.next() % most.max(1) as u64).unwrap()
    }
}

/// What tends to break a reader.
const PIECES: [&[u8]; 22] = [
    b"{",
    b"}",
    b"[",
    b"]",
    b"\"",
    b"\\",
    b",",
    b":",
    b"null",
    b"-1",
    b"1e999",
    b"18446744073709551616",
    b"\\ud800",
    b"\0",
    b"\xff\xfe",
    b"\n",
    b"*",
    b"\xe2\x80\xae",
    b"PK\x01\x02",
    b"[[[[[[[[[[[[[[[[",
    b"{\"a\":{\"a\":{\"a\":",
    b"\xf0\x9f\x8e\x89",
];

fn damaged(seeds: &[Vec<u8>], dice: &mut Dice) -> Vec<u8> {
    let mut bytes = seeds[dice.below(seeds.len())].clone();
    for _ in 0..=dice.below(6) {
        let at = dice.below(bytes.len() + 1);
        match dice.below(7) {
            0 if at < bytes.len() => bytes[at] ^= 1 << dice.below(8),
            1 => bytes.truncate(at),
            2 => {
                let piece = PIECES[dice.below(PIECES.len())];
                bytes.splice(at..at, piece.iter().copied());
            }
            3 => {
                let end = at + dice.below(bytes.len() - at + 1).min(64);
                bytes.drain(at..end);
            }
            4 => {
                let end = at + dice.below(bytes.len() - at + 1).min(256);
                let again = bytes[at..end].to_vec();
                bytes.splice(at..at, again);
            }
            5 => {
                let other = &seeds[dice.below(seeds.len())];
                let from = dice.below(other.len() + 1);
                bytes.splice(at.., other[from..].iter().copied());
            }
            _ if at < bytes.len() => bytes[at] = dice.next().to_le_bytes()[0],
            _ => {}
        }
    }
    bytes
}

fn number(name: &str, otherwise: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(otherwise)
}

/// Gives `read` each seed as it is, which it has to take, then damaged ones.
fn throw(what: &str, rounds: u64, seeds: &[Vec<u8>], read: impl Fn(&[u8]) -> bool) {
    for (index, seed) in seeds.iter().enumerate() {
        assert!(read(seed), "{what}: seed {index} is not taken");
    }
    let seed = number("FUZZ_SEED", 1);
    let mut dice = Dice(seed);
    for round in 0..number("FUZZ_ROUNDS", rounds) {
        let bytes = damaged(seeds, &mut dice);
        let started = Instant::now();
        let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(&bytes)));
        assert!(
            read.is_ok(),
            "{what} panicked, seed {seed}, round {round}: {:?}",
            String::from_utf8_lossy(&bytes)
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{what} took too long, seed {seed}, round {round}"
        );
    }
}

fn text(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(bytes)
}

fn json_of<T: DeserializeOwned>(bytes: &[u8]) -> bool {
    serde_json::from_str::<T>(&text(bytes)).is_ok()
}

const MANIFEST: &str = r#"
manifest = 1
id = "example.fuzz"
name = "Fuzz"
version = "1.0.0"
description = "Is damaged"
license = "MIT"
authors = ["Ada"]
api = "0.0.1"

[[capabilities]]
kind = "llm:use"

[[events]]
event = "message.stored"
when = { setting = "auto", kinds = ["audio"], from-me = false, chat-kinds = ["direct"] }

[[settings]]
key = "provider"
type = "provider"
scope = "app"
label = "Provider"

[[settings]]
key = "auto"
type = "bool"
scope = "app"
overrides = "chat"
default = false
enabled-when = "provider"
label = "Automatic"
description = "Does it by itself"

[[contributes.message-band]]
id = "band"
optional = true

[[contributes.chat-menu]]
id = "menu"
"#;

#[test]
fn a_damaged_manifest() {
    throw("the manifest", 20_000, &[MANIFEST.into()], |bytes| {
        manifest::parse(&text(bytes), Source::Development)
            .inspect_err(|problem| assert!(!problem.to_string().contains('\n')))
            .is_ok()
    });
}

/// The package around it: the zip, its names and the translations.
#[test]
fn a_damaged_package() {
    let sample =
        include_bytes!("../../tests/fixtures/plugins/parlo.sample-0.0.1.parlo-plugin").to_vec();
    let small = {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, content) in [
            ("parlo-plugin.toml", MANIFEST.as_bytes()),
            ("plugin.wasm", b"\0asm\x0d\0\x01\0"),
            ("i18n/pt-BR.json", br#"{"Provider": "Provedor"}"#),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap().into_inner()
    };
    throw("the package", 3_000, &[small, sample], |bytes| {
        manifest::unpack(bytes, Source::Development).is_ok()
    });
}

#[test]
fn a_damaged_tree() {
    let band = json!({"type": "Stack", "row": true, "children": [
        {"type": "Text", "spans": [{"text": {"key": "{a}", "args": {"a": "b"}}, "tone": "danger", "strong": true}]},
        {"type": "Text", "markup": "*See* https://example.com 🎉"},
        {"type": "Progress", "label": "Working"},
        {"type": "Button", "label": "Again", "action": "a"},
        {"type": "Setting", "key": "auto"},
        {"type": "Collapsible@1", "label": "More", "children": [
            {"type": "Input@1", "name": "a", "label": "A", "value": "b", "lines": 3, "max": 40, "submit": "s"},
            {"type": "Button", "label": "S", "action": "s", "if-changed": true, "menu-only": false, "tip": "T", "icon": "x"}
        ]},
        {"type": "Later"}
    ]});
    let menu = json!({"items": [
        {"label": "One", "action": "a", "icon": "captions", "when": {"kinds": ["audio"], "from-me": false}},
        {"setting": "auto"},
        {"heading": "Two"},
        {"label": "More", "items": [{"input": "a", "label": "Other", "action": "b"}, {"label": "x", "action": "c", "checked": true}]}
    ]});
    let rows = json!({"rows": [
        {"id": "account:2", "account": "2", "note": {"key": "From {account}"},
         "accepts": {"kinds": ["text"], "view-once": false, "max-bytes": 9}, "else": "No {kinds}"},
        {"id": "t", "section": "Tools", "label": {"verbatim": "CRM"}, "icon": "webhook",
         "prompt": {"label": "Prompt", "max": 400}}
    ]});
    let names = json!({"trigger": "@", "section": "Tools", "note": "Asks",
        "items": [{"id": "a", "name": "Research bot", "contacts": true}], "line": "Asks {name}"});
    let badge = json!({"icon": "webhook", "tip": "Asks the tool"});
    for anchor in Anchor::ALL {
        let seed = match anchor {
            Anchor::ForwardDestination => &rows,
            Anchor::ComposerMention => &names,
            Anchor::ChatBadge => &badge,
            _ if anchor.is_menu() => &menu,
            _ => &band,
        };
        throw(
            anchor.literal(),
            15_000,
            &[seed.to_string().into_bytes()],
            |bytes| tree::parse(anchor, &text(bytes)).is_ok(),
        );
    }
}

/// Every request a host function reads, and what is looked for in it when a
/// chat is cleared.
#[test]
fn a_damaged_request() {
    let message = json!({"account": "1", "chat": "ana", "id": "m1"});
    let chat = json!({"account": "1", "chat": "ana"});
    type Reads = fn(&[u8]) -> bool;
    let requests: [(&str, serde_json::Value, Reads); 21] = [
        (
            "media.ensure-local",
            json!({"message": message, "manual": true}),
            json_of::<types::EnsureLocal>,
        ),
        (
            "store.list",
            json!({"account": "1", "prefix": "a", "after": "b", "limit": 10}),
            json_of::<types::Query>,
        ),
        (
            "store.setting",
            json!({"key": "auto", "chat": {"account": "1", "chat": "ana"}}),
            json_of::<types::SettingRef>,
        ),
        (
            "llm.transcribe",
            json!({"provider": "p", "model": "", "blob": "b", "options": {"language": "pt"}}),
            json_of::<types::Transcribe>,
        ),
        (
            "store.get",
            serde_json::to_value(types::RecordRef {
                account: Some("1".into()),
                owner: types::Owner::default(),
                key: "a".into(),
            })
            .unwrap(),
            json_of::<types::RecordRef>,
        ),
        (
            "store.batch",
            json!({"ops": [{"op": "delete", "account": "1", "key": "a"}]}),
            json_of::<types::Batch>,
        ),
        (
            "store.set-setting",
            json!({"key": "auto", "chat": chat, "value": true}),
            json_of::<types::SetSetting>,
        ),
        (
            "llm.chat",
            json!({"provider": "p", "model": "m", "messages": [{"role": "user", "content": "a"}],
                "options": {"max-tokens": 9, "reasoning": "none"}}),
            json_of::<types::ChatRequest>,
        ),
        (
            "llm.request",
            json!({"provider": "p", "path": "/a/b", "body": {"model": "m"}}),
            json_of::<types::Post>,
        ),
        ("host.sleep", json!({"ms": 5}), json_of::<types::Sleep>),
        (
            "messages.read",
            json!({"messages": [message]}),
            json_of::<types::ReadMessages>,
        ),
        (
            "chats.get",
            json!({"chat": chat}),
            json_of::<types::GetChat>,
        ),
        (
            "outbox.status",
            json!({"ticket": "t"}),
            json_of::<types::TicketStatus>,
        ),
        (
            "outbox.resolve",
            json!({"ticket": "t", "text": "a", "mentions": ["b"], "cause": "c"}),
            json_of::<types::Resolve>,
        ),
        (
            "outbox.restore",
            json!({"ticket": "t", "text": "a", "cause": "c"}),
            json_of::<types::Restore>,
        ),
        (
            "ui.toast",
            json!({"text": {"key": "{a}", "args": {"a": {"at": 1, "style": "moment"}}}, "tone": "danger"}),
            json_of::<types::Toast>,
        ),
        (
            "ui.open",
            json!({"anchor": "dialog@1", "key": chat, "title": "T", "tree": {"type": "Stack", "children": []}}),
            json_of::<types::Open>,
        ),
        (
            "ui.refresh",
            json!({"anchor": "message-band", "chat": chat}),
            json_of::<types::Refresh>,
        ),
        (
            "store.batch, phase 5",
            json!({"ops": [{"op": "put", "owner": message, "key": "a", "value": {"text": "t"},
                "if-absent": true, "if-present": false, "blobs": {"file": "blob-1"},
                "share": "parlo.transcript", "state": "read",
                "source": {"message": message, "from-ms": 1, "to-ms": 2}}]}),
            json_of::<types::Batch>,
        ),
        (
            "store.list, shared",
            json!({"account": "1", "type": "parlo.transcript", "owner": chat, "prefix": "", "limit": 10}),
            json_of::<types::Query>,
        ),
        (
            "schedule.set",
            json!({"key": "daily", "account": "1", "at": 1_795_000_000_000_i64}),
            json_of::<types::Schedule>,
        ),
    ];
    for (name, seed, read) in requests {
        let seeds = [seed.to_string().into_bytes()];
        throw(name, 10_000, &seeds, |bytes| {
            read_for_fuzzing(&text(bytes));
            read(bytes)
        });
    }
}

/// What a handler answers beside a success.
#[test]
fn a_damaged_error() {
    let error = types::Error::new("failed", "a \"quoted\" text").retryable();
    let seeds = [serde_json::to_vec(&error).unwrap()];
    throw("an error", 10_000, &seeds, json_of::<types::Error>);
}
