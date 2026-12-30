use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde_json::{Value, json};

use super::*;
use crate::archive::Archive;
use crate::model::Delivery;
use crate::plugins::outbox::tests::fuse;
use crate::plugins::outbox::{Outbox, State, Ticket};
use crate::plugins::types::IfParked;

const ANA: &str = "15550000001@s.whatsapp.net";
const BIA: &str = "15550000002@s.whatsapp.net";
const LOCKED: &str = "15550000003@s.whatsapp.net";
const CLEARED: &str = "15550000004@s.whatsapp.net";
/// Never wrote nor was written to.
const NEW: &str = "15550000009@s.whatsapp.net";
/// The archive drops what is old as it opens, by the real clock.
static NOW: LazyLock<i64> = LazyLock::new(|| jiff::Timestamp::now().as_millisecond());
const HOUR: i64 = 60 * 60 * 1000;

/// The tables of `origin/feat/http-api`.
pub(crate) const SQL: &str = "
CREATE TABLE http_api_jobs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, chat TEXT NOT NULL,
    kind TEXT NOT NULL, body TEXT, file TEXT, file_name TEXT, mime TEXT, idempotency_key TEXT,
    state TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, retry_at INTEGER, message_id TEXT,
    error TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, failure TEXT);
CREATE UNIQUE INDEX http_api_jobs_key
    ON http_api_jobs (idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE TABLE http_api_plans (
    job TEXT PRIMARY KEY, model_version INTEGER NOT NULL, started_at INTEGER NOT NULL,
    ready_at INTEGER NOT NULL, read_ms INTEGER NOT NULL, think_ms INTEGER NOT NULL,
    reflect_ms INTEGER NOT NULL, typing_ms INTEGER NOT NULL, correct_ms INTEGER NOT NULL,
    media_ms INTEGER NOT NULL, profile INTEGER NOT NULL, variation INTEGER NOT NULL,
    jitter_ms INTEGER NOT NULL, capped INTEGER NOT NULL, new_chat INTEGER NOT NULL,
    read_words INTEGER NOT NULL, read_messages INTEGER NOT NULL, resumed_at INTEGER,
    done_ms INTEGER NOT NULL DEFAULT 0);
CREATE TABLE http_api_sends (at INTEGER NOT NULL, chat TEXT NOT NULL, job TEXT NOT NULL);
CREATE TABLE http_api_context_seen (
    chat TEXT NOT NULL, id TEXT NOT NULL, timestamp INTEGER NOT NULL, PRIMARY KEY (chat, id));
INSERT INTO meta (key, value) VALUES ('http_api_pacing_profile', '1040'),
    ('http_api_pacing_rest_seed', '77'), ('http_api_pacing_high_water', '1690000000000');
";

struct Row<'a> {
    id: &'a str,
    chat: &'a str,
    kind: &'a str,
    state: &'a str,
    file: Option<&'a str>,
    attempts: u32,
    message: Option<&'a str>,
    failure: Option<&'a str>,
    created_at: i64,
}

impl Default for Row<'_> {
    fn default() -> Self {
        Self {
            id: "",
            chat: ANA,
            kind: "text",
            state: "queued",
            file: None,
            attempts: 0,
            message: None,
            failure: None,
            created_at: *NOW - HOUR,
        }
    }
}

struct Profile {
    folder: tempfile::TempDir,
}

impl Profile {
    /// An account where the old feature ran, with these jobs in its line.
    fn new(rows: &[Row]) -> Self {
        let profile = Self {
            folder: tempfile::tempdir().unwrap(),
        };
        let archive = profile.open();
        for chat in [ANA, BIA, LOCKED, CLEARED] {
            archive.ensure_chat(chat, "Fixture").unwrap();
        }
        archive.set_locked(LOCKED, true).unwrap();
        let connection = archive.plugin_data();
        connection.execute_batch(SQL).unwrap();
        connection
            .execute(
                "INSERT INTO chat_removals (chat, through) VALUES (?1, ?2)",
                params![CLEARED, *NOW / 1000],
            )
            .unwrap();
        for row in rows {
            let file = row.file.map(|name| {
                let path = profile.folder.path().join(FILES).join(name);
                if name != "gone" {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(&path, format!("bytes of {name}")).unwrap();
                }
                path.to_string_lossy().into_owned()
            });
            connection
                .execute(
                    "INSERT INTO http_api_jobs (id, chat, kind, body, file, file_name, mime,
                        idempotency_key, state, attempts, retry_at, message_id, error, failure,
                        created_at, updated_at)
                     VALUES (?1, ?2, ?3, 'says ' || ?1, ?4, ?1 || '.bin', 'image/png', 'key ' || ?1,
                        ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
                    params![
                        row.id,
                        row.chat,
                        row.kind,
                        file,
                        row.state,
                        row.attempts,
                        (row.attempts > 0).then_some(*NOW + 5000),
                        row.message,
                        row.failure.map(|_| "why"),
                        row.failure,
                        row.created_at,
                    ],
                )
                .unwrap();
        }
        profile
    }

    fn open(&self) -> Archive {
        Archive::open_encrypted_for_test(&self.folder.path().join("archive.db"), &[7; 32]).unwrap()
    }

    fn sends(&self) -> PathBuf {
        self.folder.path().join("plugins/sends")
    }

    fn take(&self, drop_waiting: bool, covers: &dyn Fn(&str) -> bool) -> Result<bool> {
        self.take_as(drop_waiting, false, &Value::Null, covers)
    }

    fn take_as(
        &self,
        drop_waiting: bool,
        late: bool,
        app: &Value,
        covers: &dyn Fn(&str) -> bool,
    ) -> Result<bool> {
        let terms = Terms {
            drop_waiting,
            late,
            covers,
            sends: &self.sends(),
            ended: 0,
            now: *NOW,
        };
        take_over(self.open().plugin_data(), app, &terms)
    }

    /// The plugin's own record of a job, and the key it has it under.
    fn files(&self, job: &str, key: &str, record: &Value) {
        let archive = self.open();
        let connection = archive.plugin_data();
        crate::plugins::data::ensure_tables(connection).unwrap();
        for (key, value) in [
            (format!("job/{job}"), record.clone()),
            (format!("key/{key}"), json!(job)),
        ] {
            connection
                .execute(
                    "INSERT INTO plugin_records (plugin, key, chat, message, value)
                     VALUES (?1, ?2, '', '', ?3)",
                    params![PLUGIN, key, value.to_string()],
                )
                .unwrap();
        }
    }

    /// An older Parlo has a job with this key.
    fn older(&self, id: &str, key: &str, state: &str) {
        let sql = "INSERT INTO http_api_jobs (id, chat, kind, body, state, idempotency_key,
                created_at, updated_at) VALUES (?1, ?2, 'text', 'x', ?3, ?4, ?5, ?5)";
        let archive = self.open();
        let connection = archive.plugin_data();
        connection
            .execute(sql, params![id, ANA, state, key, *NOW - 1000])
            .unwrap();
    }

    fn tickets(&self) -> Vec<Ticket> {
        Outbox::open(self.open().plugin_data()).tickets().to_vec()
    }

    /// How each job that is over ended, and its error's code.
    fn ends(&self) -> BTreeMap<String, String> {
        let archive = self.open();
        let connection = archive.plugin_data();
        let Ok(mut rows) = connection.prepare("SELECT token, answer FROM plugin_ticket_ends")
        else {
            return BTreeMap::new();
        };
        let rows = rows
            .query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))
            .unwrap();
        rows.map(|row| {
            let (id, answer) = row.unwrap();
            let answer: Value = serde_json::from_str(&answer).unwrap();
            let part = &answer["parts"][0];
            let mut how = part["state"].as_str().unwrap().to_owned();
            if let Some(code) = part["error"]["code"].as_str() {
                how = format!("{how} {code}");
            }
            (id, how)
        })
        .collect()
    }

    fn count(&self, sql: &str) -> i64 {
        let archive = self.open();
        let connection = archive.plugin_data();
        connection.query_row(sql, [], |row| row.get(0)).unwrap()
    }
}

fn everywhere(_: &str) -> bool {
    true
}

/// Four that wait and one of every other end.
fn all_kinds() -> Vec<Row<'static>> {
    vec![
        Row {
            id: "first",
            ..Row::default()
        },
        Row {
            id: "photo",
            kind: "image",
            file: Some("photo"),
            ..Row::default()
        },
        Row {
            id: "again",
            chat: BIA,
            attempts: 2,
            message: Some("3EB0FA"),
            ..Row::default()
        },
        Row {
            id: "new",
            chat: NEW,
            ..Row::default()
        },
        Row {
            id: "sending",
            state: "sending",
            attempts: 1,
            ..Row::default()
        },
        Row {
            id: "stored",
            state: "sending",
            attempts: 1,
            message: Some("3EB0AA"),
            ..Row::default()
        },
        Row {
            id: "left",
            state: "sending",
            attempts: 1,
            message: Some("3EB0BB"),
            ..Row::default()
        },
        Row {
            id: "locked",
            chat: LOCKED,
            ..Row::default()
        },
        Row {
            id: "cleared",
            chat: CLEARED,
            ..Row::default()
        },
        Row {
            id: "old",
            created_at: *NOW - KEPT,
            ..Row::default()
        },
        Row {
            id: "lost",
            kind: "image",
            file: Some("gone"),
            ..Row::default()
        },
        Row {
            id: "sent",
            state: "sent",
            attempts: 1,
            ..Row::default()
        },
        Row {
            id: "refused",
            state: "failed",
            attempts: 1,
            failure: Some("rejected"),
            ..Row::default()
        },
    ]
}

/// The messages that tries of `all_kinds` made.
fn with_messages(profile: &Profile) {
    let archive = profile.open();
    for (chat, id, status) in [
        (BIA, "3EB0FA", Delivery::Failed),
        (ANA, "3EB0AA", Delivery::Pending),
        (ANA, "3EB0BB", Delivery::Read),
    ] {
        let message = crate::model::Message {
            status,
            ..crate::archive::tests::message(chat, id, *NOW / 1000 - 60, true)
        };
        archive.insert_message(&message, None).unwrap();
    }
}

fn ids(tickets: &[Ticket]) -> Vec<&str> {
    tickets.iter().map(|ticket| ticket.id.as_str()).collect()
}

#[test]
fn what_never_left_goes_on_and_what_may_have_left_does_not() {
    let profile = Profile::new(&all_kinds());
    with_messages(&profile);
    assert!(profile.take(false, &everywhere).unwrap());

    let tickets = profile.tickets();
    let waits = ["http-first", "http-photo", "http-again", "http-new"];
    assert_eq!(ids(&tickets), waits, "in the order they were asked for");
    for ticket in &tickets {
        let sender = ticket.sender.as_ref().unwrap();
        assert_eq!(ticket.state, State::Checking);
        assert_eq!(sender.plugin, PLUGIN);
        assert_eq!(sender.token.as_deref(), ticket.id.strip_prefix("http-"));
        assert!(sender.retry && sender.if_parked == IfParked::Fail);
    }
    let again = &tickets[2];
    let of = "SELECT count(*) FROM plugin_ticket_parts WHERE message = '3EB0FA'
        AND ticket = 'http-again'";
    assert_eq!(profile.count(of), 1, "the same message goes again");
    assert_eq!(again.sender.as_ref().unwrap().attempts, 2);
    assert_eq!(again.sender.as_ref().unwrap().retry_at, Some(*NOW + 5000));
    assert_eq!(tickets[3].sender.as_ref().unwrap().ask, Some(Ask::Unknown));

    let made = tickets[1].parts[0].made().unwrap();
    let PartContent::Image { blob, caption, .. } = &made.what else {
        panic!("{made:?}");
    };
    assert_eq!(caption.as_deref(), Some("says photo"));
    let kept = std::fs::read(profile.sends().join(blob)).unwrap();
    assert_eq!(kept, b"bytes of photo");
    assert!(profile.folder.path().join(FILES).join("photo").is_file());

    let ends = profile.ends();
    let ends: Vec<(&str, &str)> = ends.iter().map(|(id, how)| (&**id, &**how)).collect();
    assert_eq!(
        ends,
        [
            ("cleared", "cancelled"),
            ("left", "sent"),
            ("locked", "failed not-on-whatsapp"),
            ("lost", "failed refused"),
            ("old", "unknown"),
            ("refused", "failed failed"),
            ("sending", "unknown"),
            ("sent", "sent"),
            ("stored", "unknown"),
        ]
    );
}

/// An older Parlo that is started again may not send them a second time, and
/// what it queues then is taken over too.
#[test]
fn an_older_parlo_in_between_sends_none_of_them_and_loses_none() {
    let profile = Profile::new(&all_kinds());
    profile.take(false, &everywhere).unwrap();
    let queued = "SELECT count(*) FROM http_api_jobs WHERE state = 'queued'";
    assert_eq!(profile.count(queued), 0);
    assert_eq!(profile.count("SELECT count(*) FROM http_api_jobs"), 13);
    assert!(!profile.take(false, &everywhere).unwrap(), "only once");
    let before = profile.tickets().len();

    profile
        .open()
        .plugin_data()
        .execute(
            "INSERT INTO http_api_jobs (id, chat, kind, body, state, created_at, updated_at)
             VALUES ('later', ?1, 'text', 'x', 'queued', ?2, ?2)",
            params![ANA, *NOW],
        )
        .unwrap();
    assert!(profile.take(false, &everywhere).unwrap());
    let tickets = profile.tickets();
    assert_eq!(tickets.len(), before + 1);
    assert_eq!(tickets.last().unwrap().id, "http-later");
}

/// Ends Parlo after each step in turn: each job is in exactly one place, and
/// until the last step that is the old one.
#[test]
fn killed_at_any_step_nothing_goes_twice_and_nothing_is_lost() {
    let mut steps = 0;
    loop {
        let profile = Profile::new(&all_kinds());
        with_messages(&profile);
        fuse::light(steps);
        let ended = profile.take(false, &everywhere);
        fuse::remove();
        let queued = "SELECT count(*) FROM http_api_jobs WHERE state = 'queued'";
        if ended.is_err() {
            assert_eq!(profile.count(queued), 8, "after {steps} steps");
            assert!(profile.tickets().is_empty(), "after {steps} steps");
            assert!(profile.ends().is_empty(), "after {steps} steps");
        }
        profile.take(false, &everywhere).unwrap();
        assert_eq!(profile.count(queued), 0);
        assert_eq!(profile.tickets().len(), 4, "after {steps} steps");
        assert_eq!(profile.ends().len(), 9, "after {steps} steps");
        if ended.is_ok() {
            break;
        }
        steps += 1;
        assert!(steps < 100, "it never ends");
    }
    assert!(steps > 1, "nothing was cut");
}

#[test]
fn the_user_can_have_none_of_them_sent() {
    let profile = Profile::new(&all_kinds());
    assert!(!profile.take(true, &everywhere).unwrap());
    assert!(profile.tickets().is_empty());
    let ends = profile.ends();
    for id in ["first", "photo", "again", "new"] {
        assert_eq!(ends[id], "cancelled");
    }
    assert_eq!(ends["sending"], "unknown");
}

#[test]
fn a_chat_the_plugin_may_not_use_gets_nothing() {
    let profile = Profile::new(&all_kinds());
    profile.take(false, &|chat| chat == BIA).unwrap();
    assert_eq!(ids(&profile.tickets()), ["http-again"]);
    assert_eq!(profile.ends()["first"], "failed refused");
}

#[test]
fn the_consent_counts_what_will_be_sent_and_what_will_not() {
    let profile = Profile::new(&all_kinds());
    with_messages(&profile);
    let counts = || waiting(profile.open().plugin_data(), *NOW).unwrap();
    let all = Waiting {
        go: 5,
        locked: 1,
        old: 1,
    };
    assert_eq!(counts(), all, "one of them has lost its file");
    profile.take(false, &everywhere).unwrap();
    assert_eq!(counts(), Waiting::default());
}

#[test]
fn the_pace_goes_on_where_it_was() {
    let profile = Profile::new(&[
        Row {
            id: "one",
            ..Row::default()
        },
        Row {
            id: "two",
            state: "sent",
            attempts: 1,
            ..Row::default()
        },
    ]);
    profile
        .open()
        .plugin_data()
        .execute_batch(&format!(
            "INSERT INTO http_api_sends VALUES ({at}, '{BIA}', 'two');
             INSERT INTO http_api_context_seen VALUES ('{ANA}', 'm', {read});
             INSERT INTO http_api_plans VALUES
                ('one', 2, 10, 90, 1, 2, 3, 4, 5, 6, 1040, 990, 7, 0, 1, 12, 2, NULL, 0),
                ('two', 2, 10, 90, 1, 2, 3, 4, 5, 6, 1040, 990, 7, 0, 1, 12, 2, 20, 30);",
            at = *NOW - HOUR,
            read = *NOW / 1000,
        ))
        .unwrap();
    let read = crate::archive::tests::message(ANA, "m", *NOW / 1000, false);
    profile.open().insert_message(&read, None).unwrap();
    profile.take(false, &everywhere).unwrap();
    profile.take(false, &everywhere).unwrap();

    let archive = profile.open();
    let connection = archive.plugin_data();
    let text = |sql: &str| -> String { connection.query_row(sql, [], |row| row.get(0)).unwrap() };
    assert_eq!(
        text("SELECT profile || ' ' || seed || ' ' || high_water FROM plugin_pacing"),
        "1040 77 1690000000000"
    );
    assert_eq!(
        text("SELECT group_concat(at || chat || ticket) FROM plugin_pacing_sends"),
        format!("{}{BIA}http-two", *NOW - HOUR)
    );
    let read = text("SELECT group_concat(chat || id) FROM plugin_pacing_read");
    assert_eq!(read, format!("{ANA}m"));
    // Only what still waits has a preparation, which it was in the middle of.
    assert_eq!(
        text("SELECT group_concat(ticket || open) FROM plugin_pacing_plans"),
        "http-one1"
    );
    let plan: Value = serde_json::from_str(&text("SELECT plan FROM plugin_pacing_plans")).unwrap();
    assert_eq!(plan["ready_at"], 90);
    assert_eq!(plan["resumed_at"], 10);
    assert_eq!(
        plan["components"],
        json!({"read": 1, "think": 2, "reflect": 3, "typing": 4, "correct": 5, "media": 6})
    );
}

/// What was queued for a number that was unlinked is for no number linked
/// after it.
#[test]
fn an_unlinked_account_leaves_nothing_to_send() {
    let profile = Profile::new(&all_kinds());
    super::super::archive::unlinked(profile.open().plugin_data());
    assert!(!profile.folder.path().join(FILES).exists());
    assert!(!profile.take(false, &everywhere).unwrap());
    assert!(profile.tickets().is_empty());
}

/// A folder that takes no file is no reason to give a message up.
#[test]
fn what_cannot_be_kept_now_waits_for_the_next_start() {
    let profile = Profile::new(&all_kinds());
    let sends = profile.sends();
    std::fs::create_dir_all(sends.parent().unwrap()).unwrap();
    std::fs::write(&sends, b"in the way").unwrap();
    assert!(profile.take(false, &everywhere).is_err());
    assert!(profile.tickets().is_empty() && profile.ends().is_empty());
    std::fs::remove_file(&sends).unwrap();
    assert!(profile.take(false, &everywhere).unwrap());
    assert_eq!(profile.tickets().len(), 4);
}

/// A message that does not read is not ours to end: whoever can read it may
/// still send it.
#[test]
fn a_job_that_cannot_be_read_stays_as_it_was() {
    let rows = [
        Row {
            id: "first",
            ..Row::default()
        },
        Row {
            id: "odd",
            ..Row::default()
        },
    ];
    let profile = Profile::new(&rows);
    let odd = "UPDATE http_api_jobs SET created_at = 'yesterday' WHERE id = 'odd'";
    let archive = profile.open();
    archive.plugin_data().execute(odd, []).unwrap();
    drop(archive);
    assert!(profile.take(false, &everywhere).unwrap());
    let in_state = |state: &str| {
        profile.count(&format!(
            "SELECT count(*) FROM http_api_jobs WHERE state = '{state}'"
        ))
    };
    assert_eq!((in_state("queued"), in_state("cancelled")), (1, 1));
}

/// The same number sent it: what leaves next waits for that, whoever sends it
/// and whether or not this plugin was ever allowed.
#[test]
fn what_an_older_parlo_sent_counts_for_the_pace_of_any_plugin() {
    for adopted in [true, false] {
        counts_what_was_sent(adopted);
    }
}

fn counts_what_was_sent(adopted: bool) {
    let profile = Profile::new(&all_kinds());
    if adopted {
        profile.take(false, &everywhere).unwrap();
    }
    let sent = "INSERT INTO http_api_sends (at, chat, job) VALUES (?1, 'a', 'since')";
    let archive = profile.open();
    archive.plugin_data().execute(sent, [*NOW]).unwrap();
    drop(archive);
    let counted = "SELECT count(*) FROM plugin_pacing_sends WHERE ticket = 'http-since'";
    assert_eq!(profile.count(counted), 1);
    assert_eq!(profile.count(counted), 1, "once");
}

/// The client repeats its request at whichever Parlo runs, and the message
/// leaves once.
#[test]
fn the_same_key_leaves_once_across_both_parlos() {
    // How the job of this Parlo stands, and then the one of the older Parlo;
    // which of them waits after, and how they end.
    for (this, other, waits, ends) in [
        ("queued", "queued", &["http-first"][..], ["", "cancelled"]),
        ("queued", "sent", &[], ["sent", "sent"]),
        ("queued", "sending", &[], ["unknown", "unknown"]),
        ("queued", "cancelled", &["http-first"], ["", "cancelled"]),
        ("unsent", "queued", &[], ["", "cancelled"]),
        ("unsent", "sent", &[], ["sent", "sent"]),
        ("sent", "queued", &[], ["sent", "cancelled"]),
        ("sending", "queued", &[], ["unknown", "cancelled"]),
        ("cancelled", "queued", &["http-later"], ["cancelled", ""]),
        // Its seven days are over, and nobody knows of it any more.
        ("forgotten", "queued", &["http-later"], ["", ""]),
    ] {
        let told = format!("{this} here, {other} there");
        let row = Row {
            id: "first",
            state: this,
            ..Row::default()
        };
        let known = !matches!(this, "unsent" | "forgotten");
        let profile = Profile::new(if known {
            std::slice::from_ref(&row)
        } else {
            &[]
        });
        profile.take(false, &everywhere).unwrap();
        let unsent = json!({"kind": "text", "unsent": {"text": "x"}});
        let record = if this == "unsent" {
            unsent
        } else {
            json!({"kind": "text"})
        };
        profile.files("first", "a\u{1}1\u{1}0", &record);
        // What is in memory meanwhile.
        let mut outbox = Outbox::open(profile.open().plugin_data());

        profile.older("later", "a\u{1}\0", other);
        let all = profile.take_as(false, true, &Value::Null, &everywhere);
        all.unwrap();
        assert_eq!(ids(&profile.tickets()), waits, "{told}");
        outbox.take_in(profile.open().plugin_data());
        assert_eq!(ids(outbox.tickets()), waits, "{told}, in memory");
        let ended = profile.ends();
        let ended = ["first", "later"].map(|job| ended.get(job).map_or("", String::as_str));
        assert_eq!(ended, ends, "{told}");
    }
}

/// What comes later is messages, and nothing the user was told of once: an
/// account linked since has the limits every account has.
#[test]
fn what_comes_late_brings_no_pace_no_limits_and_no_old_answer() {
    let pace = json!({"quiet_start": "00:00", "quiet_end": "00:00", "per_day": 500});
    let app = json!({"http_api": true, "http_api_pacing": pace});
    let take = |late: bool| {
        let profile = Profile::new(&all_kinds());
        profile.take_as(true, late, &app, &everywhere).unwrap();
        let limits = crate::plugins::pacing::caps(profile.open().plugin_data()).unwrap();
        let kept = "SELECT count(*) FROM sqlite_master WHERE name = 'plugin_pacing'";
        let has_pace = profile.count(kept) > 0
            && profile.count("SELECT count(*) FROM plugin_pacing WHERE settings IS NOT NULL") > 0;
        (
            profile.tickets().len(),
            has_pace,
            limits == outbox::Caps::default(),
        )
    };
    assert_eq!(take(false), (0, true, false));
    let (wait, has_pace, usual) = take(true);
    assert!(wait > 0, "the answer was given for others");
    assert!(!has_pace && usual);
}
