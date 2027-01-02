//! The change log with a real worker: who is waited for, and who is not.

use super::*;

const GUARD: &str = "example.guard";

impl Stage {
    /// The entries that wait in the account's log.
    fn waiting(&self) -> i64 {
        let query = "SELECT count(*) FROM plugin_changes WHERE previous IS NOT NULL";
        let archive = self.worker.archive.plugin_data();
        archive.query_row(query, [], |row| row.get(0)).unwrap_or(0)
    }

    /// An edit arrives.
    fn edited(&mut self, chat: &str, id: &str, text: &str) {
        let content = Content::text(text);
        let archive = &self.worker.archive;
        archive.set_edited_content(chat, id, &content, &[]).unwrap();
        self.worker.emit_chats();
    }
}

#[tokio::test]
async fn an_edit_waits_for_a_plugin_that_does_not_run_and_goes_with_its_switch() {
    let mut stage = Stage::new();
    stage.connect().await;
    let rest = "on-error = \"park\"\ntimeout = 60\n\n[[events]]\nevent = \"message.edited@1\"\nwhen = { setting = \"on\" }\n\n[[settings]]\nkey = \"on\"\ntype = \"bool\"\nscope = \"app\"\ndefault = false\nlabel = \"On\"";
    stage.guard(rest).await;
    stage.open(PEER).await;
    stage.edited(PEER, "m1", "before it is on");
    assert_eq!(stage.waiting(), 0);

    let set = |stage: &Stage, on: bool| {
        let files = stage.shared.files();
        files.run(move |files| files.set_setting(GUARD, "on", on.into()));
    };
    set(&stage, true);
    let live = stage.shared.live(GUARD).unwrap();
    stage
        .until("the switch", |stage| {
            let on = |saved: Option<&serde_json::Value>| saved == Some(&true.into());
            stage
                .shared
                .with_saved(&live, None, |saved| on(saved("on").app))
        })
        .await;
    stage.sees("").await;
    stage.shared.put_away(GUARD, true);
    stage.edited(PEER, "m1", "while it is away");
    // Its scope leaves out locked chats.
    stage.edited(LOCKED, "m1", "elsewhere");
    assert_eq!(stage.waiting(), 1);
    stage.sees("").await;
    assert_eq!(stage.waiting(), 1, "it waits");

    set(&stage, false);
    stage
        .until("the log to be empty", |stage| stage.waiting() == 0)
        .await;
    stage.edited(PEER, "m1", "after it is off");
    assert_eq!(stage.waiting(), 0);
}

/// Nor is the switch off when nobody can say what it is: what waits stays, and
/// what changes meanwhile comes to it, until it is set again.
#[tokio::test]
async fn a_damaged_switch_loses_no_change() {
    let mut stage = Stage::new();
    stage.connect().await;
    let rest = "on-error = \"park\"\ntimeout = 60\n\n[[events]]\nevent = \"message.edited@1\"\nwhen = { setting = \"on\" }\n\n[[settings]]\nkey = \"on\"\ntype = \"bool\"\nscope = \"app\"\ndefault = false\nlabel = \"On\"";
    stage.guard(rest).await;
    stage.choose(GUARD, "on", true.into()).await;
    stage.open(PEER).await;
    stage.sees("").await;
    stage.shared.put_away(GUARD, true);
    stage.edited(PEER, "m1", "before");
    assert_eq!(stage.waiting(), 1);
    stage
        .again(|folder| {
            let app = rusqlite::Connection::open(folder.join("plugins.db")).unwrap();
            let damage = "UPDATE plugin_settings SET value = '{' WHERE key = 'on'";
            assert_eq!(app.execute(damage, []).unwrap(), 1);
        })
        .await;
    stage.sees("").await;
    assert_eq!(stage.waiting(), 1, "what waited");
    stage.edited(PEER, "m1", "meanwhile");
    stage.sees("").await;
    assert_eq!(stage.waiting(), 2, "and what came");

    stage.choose(GUARD, "on", true.into()).await;
    stage
        .until("both to be heard", |stage| stage.waiting() == 0)
        .await;
}

/// The same while what the user chose before it was a plugin is not taken over.
#[tokio::test]
async fn a_switch_that_is_not_taken_over_yet_loses_no_change() {
    let mut stage = Stage::new();
    stage.connect().await;
    let rest = "on-error = \"park\"\ntimeout = 60\n\n[[events]]\nevent = \"message.edited@1\"\nwhen = { setting = \"on\" }\n\n[[settings]]\nkey = \"on\"\ntype = \"bool\"\nscope = \"app\"\ndefault = false\nlabel = \"On\"";
    stage.guard(rest).await;
    stage.open(PEER).await;
    stage.shared.not_taken_over_yet(GUARD, true);
    stage.sees("").await;
    stage.edited(PEER, "m1", "meanwhile");
    stage.sees("").await;
    assert_eq!(stage.waiting(), 1);
    // It had been off.
    stage.shared.not_taken_over_yet(GUARD, false);
    stage
        .until("the log to be empty", |stage| stage.waiting() == 0)
        .await;
}
