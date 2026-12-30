//! What old features left in an account's archive, on its worker's connection.
//!
//! Nothing here keeps an archive from opening, nor makes what the user does
//! fail: trouble with a feature rolls back all that was done for it, and for
//! the rest of the run [`TROUBLE`] says so.

use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::Value;

use super::{Chosen, FEATURES, Feature, Item, Rows, calls, history, jobs, tools};
use crate::plugins::data::Error;
use crate::plugins::data::{self, settings};
use crate::plugins::outbox;
use crate::plugins::types::code;

/// The tone guard's texts that wait to be sent.
pub(super) const HELD: &str = "parlo_tone_guard";

/// The `meta` keys of how far each plugin's adoption came here: this and the
/// plugin. Whoever unlinks the account empties `meta`.
const STATE: &str = "parlo_legacy/";

/// The `meta` keys of the chats whose old rows have to go, and the first key
/// after them.
const OWED: &str = "parlo_legacy_owed/";
const OWED_END: &str = "parlo_legacy_owed0";
/// In the order of their text, the most last.
const MESSAGES: &str = "0";
const CLEARED: &str = "0c";
const DELETED: &str = "1";

/// What went of a chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Went {
    Messages,
    /// The user cleared it: all but its settings.
    Content,
    Chat,
}

/// For this connection, the plugins whose old tables could not be worked on.
const TROUBLE: &str = "CREATE TEMP TABLE IF NOT EXISTS plugin_legacy_off (plugin PRIMARY KEY)";

/// A longer text than a plugin can keep in one record.
const LONGEST: usize = 900 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    /// The host wrote the chats' settings.
    Written,
    /// The plugin filed the rest, but for rows it may not see.
    Partly,
    Finished,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            Self::Written => "written",
            Self::Partly => "partly",
            Self::Finished => "finished",
        }
    }

    /// Whether the plugin is offered nothing more.
    pub fn is_over(self) -> bool {
        self != Self::Written
    }
}

/// One thing that is done whole or not at all, for tests to end Parlo between
/// two of them.
pub(super) fn step<T, E: From<Cut>>(
    work: impl FnOnce() -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    #[cfg(test)]
    outbox::tests::fuse::before_a_commit().map_err(|_| Cut)?;
    let done = work()?;
    #[cfg(test)]
    outbox::tests::fuse::committed();
    Ok(done)
}

/// Parlo ended, in a test.
#[derive(Debug)]
pub(super) struct Cut;

impl From<Cut> for std::io::Error {
    fn from(_: Cut) -> Self {
        std::io::ErrorKind::Interrupted.into()
    }
}

impl From<Cut> for rusqlite::Error {
    fn from(_: Cut) -> Self {
        Self::ExecuteReturnedResults
    }
}

impl From<Cut> for Error {
    fn from(_: Cut) -> Self {
        Self::new(code::FAILED, "interrupted")
    }
}

pub(super) fn atomically<T>(
    connection: &Connection,
    work: impl FnOnce() -> Result<T>,
) -> Result<T> {
    step(|| {
        let transaction = connection.unchecked_transaction()?;
        let value = work()?;
        transaction.commit()?;
        Ok(value)
    })
}

/// The id a chat goes by now, in SQL: its number, once its privacy id was
/// mapped.
pub(super) fn canonical(chat: &str) -> String {
    format!(
        "CASE WHEN {chat} LIKE '%@lid' THEN ifnull((SELECT pn || '@s.whatsapp.net' FROM lids
            WHERE lid = substr({chat}, 1, length({chat}) - 4)), {chat}) ELSE {chat} END"
    )
}

pub(super) fn exists(connection: &Connection, table: &str) -> Result<bool> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE name = ?1)")?
        .query_row([table], |row| row.get(0))
}

fn left() -> impl Iterator<Item = &'static Feature> {
    FEATURES.iter().filter(|feature| !feature.is_compiled_in())
}

/// Takes over what cannot wait for a plugin, every time the archive opens: a
/// Parlo that still has the feature may have used it in between. Runs after
/// `data::lifecycle` looked at whose archive it is.
pub(crate) fn open(connection: &Connection) {
    for feature in left() {
        let taken = take_in(connection, feature, super::DROPS);
        noted(connection, feature, "could not be taken over", taken);
    }
}

fn take_in(connection: &Connection, feature: &Feature, drops: bool) -> Result<()> {
    if feature.plugin == jobs::PLUGIN {
        jobs::count_sent(connection)?;
    }
    let names = feature.tables().chain(feature.triggers.iter().copied());
    let mut any = false;
    for name in names {
        any |= exists(connection, name)?;
    }
    if !any {
        return Ok(());
    }
    atomically(connection, || {
        if feature.held && exists(connection, HELD)? {
            hold(connection, feature.plugin)?;
        }
        // Only now, or a chat deleted by a Parlo that has them no more would
        // leave texts behind that nobody knows of.
        for trigger in feature.triggers {
            connection.execute_batch(&format!("DROP TRIGGER IF EXISTS main.\"{trigger}\""))?;
        }
        sweep(connection, feature)
    })?;
    if drops && state(connection, feature.plugin)? == Some(State::Finished) {
        drop_tables(connection, feature)?;
    }
    Ok(())
}

/// Notes what went wrong, and lets the feature rest until the next open.
pub(super) fn noted(connection: &Connection, feature: &Feature, what: &str, done: Result<()>) {
    let Err(error) = done else { return };
    // Never SQLite's own text, which may quote what is stored.
    log::warn!(
        "what {} left in an archive {what}, and stays as it is: {:?}",
        feature.name,
        error.sqlite_error_code()
    );
    let noted = connection.execute_batch(TROUBLE).and_then(|()| {
        connection.execute(
            "INSERT OR IGNORE INTO temp.plugin_legacy_off (plugin) VALUES (?1)",
            [feature.plugin],
        )
    });
    if noted.is_err() {
        log::warn!("and that could not be noted");
    }
}

pub(super) fn in_trouble(connection: &Connection, plugin: &str) -> Result<bool> {
    let any: bool = connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM sqlite_temp_master WHERE name = 'plugin_legacy_off')",
        )?
        .query_row([], |row| row.get(0))?;
    Ok(any
        && connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM temp.plugin_legacy_off WHERE plugin = ?1)",
            [plugin],
            |row| row.get(0),
        )?)
}

/// Makes a held send of each text the tone guard held, which waits for the
/// user. Nothing is parsed: a quote or a mention that does not read is dropped
/// when the card is drawn, never the text.
///
/// Called inside a transaction, with the rows it deletes.
fn hold(connection: &Connection, plugin: &str) -> Result<()> {
    let any: bool =
        connection.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {HELD})"), [], |row| {
            row.get(0)
        })?;
    if !any {
        return Ok(());
    }
    outbox::ensure_tables(connection)?;
    data::ensure_tables(connection)?;
    // A later version of the feature added it.
    let scenario: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = 'scenario')",
        [HELD],
        |row| row.get(0),
    )?;
    let scenario = if scenario { "scenario" } else { "NULL" };
    let chat = canonical("chat");
    // The id says which row it was, so that one is never held twice.
    connection.execute_batch(&format!(
        "CREATE TEMP TABLE plugin_legacy_held AS
         SELECT 'tg-' || ifnull(id, 'row-' || rowid) AS ticket, {chat} AS chat,
            CAST(text AS TEXT) AS text, CAST(ifnull(mentions, '[]') AS TEXT) AS mentions,
            CAST(quote_id AS TEXT) AS quote, CAST(quote_chat AS TEXT) AS quote_chat,
            CAST(editing AS TEXT) AS editing, CAST(blocked AS INTEGER) AS blocked,
            CAST(reason AS TEXT) AS reason, CAST({scenario} AS TEXT) AS scenario,
            min(max(CAST(created_at AS INTEGER), 0), 99999999999) * 1000 AS at
         FROM main.{HELD}
         WHERE 'tg-' || ifnull(id, 'row-' || rowid) NOT IN (SELECT id FROM plugin_tickets)
         ORDER BY created_at, rowid"
    ))?;
    connection.execute(
        "INSERT INTO plugin_tickets (id, chat, origin, kind, state, passed, transformed, typed,
            typed_mentions, text, mentions, quote, quote_chat, editing, findings, checked_by,
            created_at, removal)
         SELECT ticket, chat, 'user', iif(editing IS NULL, 'text', 'edit'), 'parked', '[]', 1,
            text, mentions, text, mentions, quote, quote_chat, editing, iif(blocked, ?1, ?2), '[]',
            at, (SELECT through FROM chat_removals r WHERE r.chat = h.chat)
         FROM temp.plugin_legacy_held h ORDER BY h.rowid",
        outbox::converted(),
    )?;
    connection.execute_batch(
        "INSERT INTO plugin_ticket_parts (ticket, part, state, kind)
         SELECT ticket, 0, 'waiting', 'text' FROM temp.plugin_legacy_held;",
    )?;
    // Why, for the plugin's part of the card.
    connection.execute(
        "INSERT INTO plugin_records (plugin, key, chat, message, ticket, value)
         SELECT ?1, 'held', chat, '', ticket, json_object('reason', reason, 'scenario', scenario)
         FROM temp.plugin_legacy_held WHERE true ON CONFLICT DO NOTHING",
        [plugin],
    )?;
    connection.execute_batch(&format!(
        "DROP TABLE temp.plugin_legacy_held; DELETE FROM main.{HELD};"
    ))
}

/// Deletes the rows of messages and chats that are gone, which the feature's
/// own code did.
fn sweep(connection: &Connection, feature: &Feature) -> Result<()> {
    for (table, message) in feature.message_tables {
        if exists(connection, table)? {
            let chat = canonical("t.chat");
            connection.execute(
                &format!(
                    "DELETE FROM {table} AS t WHERE NOT EXISTS
                     (SELECT 1 FROM messages m WHERE m.chat = {chat} AND m.id = t.{message})"
                ),
                [],
            )?;
        }
    }
    for table in feature.by_chat() {
        if exists(connection, table)? {
            let chat = canonical("t.chat");
            connection.execute(
                &format!(
                    "DELETE FROM {table} AS t WHERE {chat} IN (SELECT r.chat FROM chat_removals r
                     WHERE NOT EXISTS (SELECT 1 FROM chats c WHERE c.id = r.chat))"
                ),
                [],
            )?;
        }
    }
    Ok(())
}

/// Drops its tables, but for those another feature in this build reads. The
/// history's list of files goes once the worker deleted them.
fn drop_tables(connection: &Connection, feature: &Feature) -> Result<()> {
    if feature
        .read_by
        .is_some_and(|key| super::WRITTEN.contains(key))
    {
        return Ok(());
    }
    atomically(connection, || {
        for table in feature.tables() {
            connection.execute_batch(&format!("DROP TABLE IF EXISTS main.\"{table}\""))?;
        }
        if feature.plugin == history::PLUGIN && exists(connection, history::FILES)? {
            let query = format!("SELECT NOT EXISTS(SELECT 1 FROM main.{})", history::FILES);
            if connection.query_row(&query, [], |row| row.get(0))? {
                connection.execute_batch(&format!("DROP TABLE main.{}", history::FILES))?;
            }
        }
        Ok(())
    })
}

/// Notes, in the user's transaction, what went of a chat.
pub(crate) fn owe(connection: &Connection, chat: &str, went: Went) -> Result<()> {
    let mut any = false;
    for table in left().flat_map(Feature::tables) {
        any |= exists(connection, table)?;
    }
    if any {
        let what = match went {
            Went::Messages => MESSAGES,
            Went::Content => CLEARED,
            Went::Chat => DELETED,
        };
        connection
            .prepare_cached(
                "INSERT INTO meta (key, value) VALUES (?1 || ?2, ?3)
                 ON CONFLICT (key) DO UPDATE SET value = MAX(value, excluded.value)",
            )?
            .execute([OWED, chat, what])?;
    }
    Ok(())
}

/// Deletes what [`owe`] noted, with no transaction open.
pub(crate) fn settle(connection: &Connection) {
    let owes = connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM meta WHERE key >= ?1 AND key < ?2)")
        .and_then(|mut owes| owes.query_row([OWED, OWED_END], |row| row.get(0)));
    if !matches!(owes, Ok(true)) {
        return;
    }
    let mut all = true;
    for feature in left() {
        if in_trouble(connection, feature.plugin).unwrap_or(true) {
            all = false;
            continue;
        }
        let settled = atomically(connection, || {
            let with_chat = feature.by_chat().map(|table| (table, DELETED));
            let with_content = feature.chat_content.iter().map(|table| (*table, CLEARED));
            for (table, least) in with_chat.chain(with_content) {
                if exists(connection, table)? {
                    let chat = canonical("t.chat");
                    connection.execute(
                        &format!(
                            "DELETE FROM {table} AS t WHERE EXISTS
                             (SELECT 1 FROM meta WHERE key = ?1 || {chat} AND value >= ?2)"
                        ),
                        [OWED, least],
                    )?;
                }
            }
            sweep(connection, feature)
        });
        all &= settled.is_ok();
        noted(connection, feature, "could not be tidied", settled);
    }
    if all {
        let struck = connection.execute(
            "DELETE FROM meta WHERE key >= ?1 AND key < ?2",
            [OWED, OWED_END],
        );
        if struck.is_err() {
            log::warn!("what old features have to forget will be looked at again");
        }
    }
}

/// The account was unlinked: nothing of it stays.
pub(crate) fn unlinked(connection: &Connection) {
    for feature in left() {
        let emptied = feature.tables().try_for_each(|table| {
            if exists(connection, table)? {
                connection.execute(&format!("DELETE FROM main.\"{table}\""), [])?;
            }
            Ok(())
        });
        noted(connection, feature, "could not be deleted", emptied);
        if feature.plugin == jobs::PLUGIN {
            let emptied = jobs::forget(connection);
            noted(connection, feature, "could not be deleted", emptied);
        }
    }
}

/// Whether the plugin has still to file something of the feature's about this
/// message. `chat` is the id the chat goes by now.
pub(crate) fn waits(
    connection: &Connection,
    feature: &Feature,
    chat: &str,
    message: &str,
) -> Result<bool> {
    if state(connection, feature.plugin)?.is_some_and(State::is_over) {
        return Ok(false);
    }
    for (table, id) in feature.message_tables {
        if !exists(connection, table)? {
            continue;
        }
        let of = canonical("t.chat");
        let any: bool = connection
            .prepare_cached(&format!(
                "SELECT EXISTS(SELECT 1 FROM {table} t WHERE t.{id} = ?2 AND {of} = ?1)"
            ))?
            .query_row([chat, message], |row| row.get(0))?;
        if any {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn state(connection: &Connection, plugin: &str) -> Result<Option<State>> {
    let word: Option<String> = connection
        .prepare_cached("SELECT value FROM meta WHERE key = ?1 || ?2")?
        .query_row([STATE, plugin], |row| row.get(0))
        .optional()?;
    Ok(word.map(|word| match word.as_str() {
        "written" => State::Written,
        "partly" => State::Partly,
        _ => State::Finished,
    }))
}

/// There is more for a plugin that had filed everything. Inside the caller's
/// transaction.
pub(super) fn offer_again(connection: &Connection, plugin: &str) -> Result<()> {
    match state(connection, plugin)? {
        Some(known) if known.is_over() => set_state(connection, plugin, State::Written),
        _ => Ok(()),
    }
}

fn set_state(connection: &Connection, plugin: &str, state: State) -> Result<()> {
    connection.execute(
        "INSERT INTO meta (key, value) VALUES (?1 || ?2, ?3)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![STATE, plugin, state.word()],
    )?;
    Ok(())
}

/// Writes the settings chats had, once: `app` is what `settings.json` said, and
/// `old` this account's settings file. What the user chose in the plugin since
/// stays.
pub(crate) fn adopt_chats(
    connection: &Connection,
    feature: &Feature,
    app: &Value,
    old: Option<&Value>,
) -> std::result::Result<State, Error> {
    if in_trouble(connection, feature.plugin)? {
        return Err(Error::new(
            code::UNAVAILABLE,
            "what the feature kept here could not be read",
        ));
    }
    match state(connection, feature.plugin)? {
        // Asked again, since the app is not done or the plugin may see more.
        Some(State::Partly) => {
            step(|| set_state(connection, feature.plugin, State::Written))?;
            return Ok(State::Written);
        }
        Some(state) => return Ok(state),
        None => {}
    }
    let mut chosen: Vec<Chosen> = feature
        .chats
        .and_then(|key| old?.get(key))
        .map(feature.of_chats)
        .unwrap_or_default();
    for (table, column, setting) in feature.chat_tables {
        if !exists(connection, table)? {
            continue;
        }
        let value = column.unwrap_or("NULL");
        let mut rows = connection.prepare(&format!(
            "SELECT CAST(chat AS TEXT), CAST({value} AS TEXT) FROM {table}"
        ))?;
        let rows = rows.query_map([], |row| {
            let value: Option<String> = row.get(1)?;
            Ok((row.get(0)?, value))
        })?;
        for row in rows {
            let (chat, value) = row?;
            let value = value.map_or(Value::Bool(true), Value::String);
            chosen.push((chat, setting, value));
        }
    }
    chosen.retain(|(chat, _, value)| !chat.is_empty() && says_something(value));
    if feature.plugin == calls::PLUGIN {
        calls::note_all(connection)?;
    }
    if feature.plugin == tools::PLUGIN {
        chosen = tools::allowed(connection, app)?;
    }
    step(|| {
        settings::take_over(connection, feature.plugin, &chosen, |connection| {
            if feature.plugin == tools::PLUGIN {
                tools::add_marks(connection, &chosen)?;
            }
            set_state(connection, feature.plugin, State::Written)
        })
    })?;
    Ok(State::Written)
}

/// Whether a chat's old value is one, and not what a chat without any has.
fn says_something(value: &Value) -> bool {
    match value {
        Value::Bool(on) => *on,
        Value::String(text) => !text.trim().is_empty(),
        _ => false,
    }
}

/// The plugin filed what it could see of this account.
pub(crate) fn finish(
    connection: &Connection,
    feature: &Feature,
    partly: bool,
    drops: bool,
) -> Result<()> {
    if state(connection, feature.plugin)?.is_some_and(State::is_over) {
        return Ok(());
    }
    let state = if partly {
        State::Partly
    } else {
        State::Finished
    };
    atomically(connection, || set_state(connection, feature.plugin, state))?;
    if drops && !partly {
        let dropped = drop_tables(connection, feature);
        noted(connection, feature, "could not be deleted", dropped);
    }
    Ok(())
}

/// Some rows of an item.
#[derive(Debug, Default)]
pub(crate) struct Page {
    pub rows: Vec<Value>,
    /// The files that go with some of them, by their place in `rows`.
    pub files: Vec<(usize, history::Held)>,
    /// Where to go on, unless this was the end.
    pub after: Option<i64>,
    /// Some were left out.
    pub withheld: bool,
}

/// Rows of one page, and about how many bytes.
const ROWS: usize = 200;
const BYTES: usize = 512 * 1024;

/// Reads a page of an item after the row `after`. `allowed` leaves out the
/// chats the plugin may not see.
pub(crate) fn page(
    connection: &Connection,
    account: &str,
    plugin: &str,
    item: &Item,
    after: i64,
    allowed: impl Fn(&str) -> bool,
) -> Result<Page> {
    let mut page = Page::default();
    let Rows::Archive {
        table,
        query,
        row,
        files,
    } = &item.rows
    else {
        return Ok(page);
    };
    if !exists(connection, table)? || state(connection, plugin)?.is_some_and(State::is_over) {
        return Ok(page);
    }
    // An error of the query itself is the caller's: nothing was read then.
    let query = query.replace("{chat}", &canonical("t.chat"));
    let mut statement = connection.prepare_cached(&query)?;
    let mut rows = statement.query([after])?;
    let (mut last, mut bytes) = (after, 0);
    while let Some(next) = rows.next()? {
        if page.rows.len() == ROWS || bytes > BYTES {
            page.after = Some(last);
            break;
        }
        last = next.get(0)?;
        let read = match row(account, next) {
            Ok(read) => read,
            // Damaged: it stays where it is, and keeps no other from coming.
            Err(_) => {
                page.withheld = true;
                continue;
            }
        };
        let [message, chat, call] = ["message", "chat", "call"].map(|of| read[of]["chat"].as_str());
        let chat = message.or(chat).or(call).or(read["chat"].as_str());
        let chat = chat.unwrap_or_default();
        let size = read.to_string().len();
        let is_new = item.name == jobs::ITEM && !jobs::is_known(connection, chat)?;
        if !(is_new || allowed(chat)) || size > LONGEST {
            page.withheld = true;
            continue;
        }
        bytes += size;
        if let Some(files) = files {
            page.files.push((page.rows.len(), files(next)?));
        }
        page.rows.push(read);
    }
    Ok(page)
}

/// How many messages and chats have something of the feature's here.
pub(crate) fn counts(connection: &Connection, feature: &Feature) -> Result<(usize, usize)> {
    let count = |table: &str, what: &str| -> Result<usize> {
        if !exists(connection, table)? {
            return Ok(0);
        }
        let query = format!("SELECT count(*) FROM (SELECT DISTINCT {what} FROM {table})");
        let count: i64 = connection.query_row(&query, [], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or_default())
    };
    let mut counts = (0, 0);
    if state(connection, feature.plugin)?.is_none() {
        for (table, message) in feature.message_tables {
            counts.0 += count(table, &format!("chat, {message}"))?;
        }
        for (table, ..) in feature.chat_tables {
            counts.1 += count(table, "chat")?;
        }
        if feature.plugin == tools::PLUGIN {
            counts.1 += count(tools::TOOLS, "chat")? + count(tools::CHATS, "chat")?;
        }
    }
    Ok(counts)
}
