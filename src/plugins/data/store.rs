//! Records: what `store.get`, `store.list` and `store.batch` do.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, Row, Rows, params, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::blobs::{self, Folder, Kept, Staged};
use super::settings::parse;
use super::{
    Error, Writer, atomically, calls, canonical, check_owner, check_usage, install, ready, shared,
    usage,
};
use crate::plugins::types::{
    self, CallRef, ChatRef, Claim, MessageRef, Op, Owner, Page, Query, Record, RecordRef,
    Source as Origin, TicketRef, code,
};

pub const RECORDS_PER_BATCH: usize = 500;
/// Keys and values of one batch, and of one page of a list.
pub const BYTES_PER_BATCH: usize = 1024 * 1024;
/// Of a record's key, and of a schedule's.
const BYTES_PER_KEY: usize = 512;
/// The names a plugin gives to the files of a record.
const FILES_PER_RECORD: usize = 16;
const BYTES_PER_FILE_NAME: usize = 64;

/// The account whose archive holds the record, or `None` for the app's
/// database.
pub fn account(at: &RecordRef) -> Result<Option<&str>, Error> {
    account_of(at.account.as_deref(), Some(&at.owner))
}

fn place_of(op: &Op) -> &RecordRef {
    match op {
        Op::Put(record) => &record.at,
        Op::Delete(at) => at,
    }
}

/// A database that holds records: an account's archive or, with no account,
/// the app's.
#[derive(Clone, Copy)]
pub struct Store<'a> {
    pub account: Option<&'a str>,
    pub connection: &'a Connection,
    /// The files its records keep.
    pub folder: &'a Folder,
}

/// A record that was read.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// With no blobs: they are in `files`.
    pub record: Record,
    /// By the plugin's names for them.
    pub files: Vec<(String, Kept)>,
}

impl Found {
    /// As the plugin gets it: `give` makes a blob id for the instance that
    /// reads.
    pub fn told(self, mut give: impl FnMut(Kept) -> String) -> Record {
        let Self { mut record, files } = self;
        record.blobs = files
            .into_iter()
            .map(|(name, file)| (name, give(file)))
            .collect();
        record
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub records: Vec<Found>,
    /// Present while there may be more.
    pub after: Option<String>,
}

impl Listed {
    pub fn told(self, mut give: impl FnMut(Kept) -> String) -> Page {
        let records = self.records.into_iter();
        Page {
            records: records.map(|found| found.told(&mut give)).collect(),
            after: self.after,
        }
    }
}

/// Why a batch was not written.
#[derive(Clone, Debug, PartialEq)]
pub enum Refused {
    Error(Error),
    /// `if-absent` of this operation found a record.
    Exists {
        op: usize,
        found: Box<Found>,
    },
}

impl Refused {
    pub fn told(self, give: impl FnMut(Kept) -> String) -> types::Error {
        match self {
            Self::Error(error) => error.into(),
            Self::Exists { op, found } => {
                let mut error = types::Error::new(code::EXISTS, "there is such a record already");
                error.detail = Some(json!({ "op": op, "record": found.told(give) }));
                error
            }
        }
    }

    fn at(self, op: usize) -> Self {
        match self {
            Self::Error(error) => Self::Error(at_op(error, op)),
            Self::Exists { found, .. } => Self::Exists { op, found },
        }
    }
}

impl From<Error> for Refused {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

impl From<rusqlite::Error> for Refused {
    fn from(error: rusqlite::Error) -> Self {
        Self::Error(error.into())
    }
}

/// The one account (or the app) all of a batch writes to, since a batch over
/// two databases could not be atomic.
pub fn target(ops: &[Op]) -> Result<Option<&str>, Error> {
    let Some(first) = ops.first() else {
        return Ok(None);
    };
    let target = account(place_of(first))?;
    for op in ops {
        if account(place_of(op))? != target {
            return Err(invalid("a batch writes to one account, or to the app"));
        }
    }
    Ok(target)
}

pub fn get(store: Store<'_>, plugin: &str, at: &RecordRef) -> Result<Option<Value>, Error> {
    if account(at)? != store.account {
        return Err(invalid("the record belongs to another account"));
    }
    if !ready(store.connection)? {
        return Ok(None);
    }
    let (chat, message, ticket, call) = place(store.connection, &at.owner)?;
    let value: Option<String> = store
        .connection
        .prepare_cached(
            "SELECT value FROM plugin_records
             WHERE plugin = ?1 AND key = ?2 AND chat = ?3 AND message = ?4
             AND ticket = ?5 AND call = ?6",
        )?
        .query_row([plugin, &at.key, &chat, message, ticket, &call], |row| {
            row.get(0)
        })
        .optional()?;
    value.as_deref().map(parse).transpose()
}

/// Puts and deletes, all or none. A put for a chat or message that was removed
/// fails with `gone`; deleting what is not there is not an error. `detail.op`
/// is the index of the operation that failed.
///
/// `staged` has the blobs the records name, in the folder of this database.
/// Those no record took, all of them when this fails, are deleted.
pub fn batch(
    store: Store<'_>,
    writer: &Writer<'_>,
    ops: &[Op],
    staged: Staged,
) -> Result<(), Refused> {
    let connection = store.connection;
    let values = values(store, ops, &staged)?;
    let installed = ready(connection)?;
    if values.iter().all(Option::is_none) && !installed {
        return Ok(());
    }
    let written = atomically(connection, || {
        if !installed {
            install(connection, store.account.is_some())?;
        }
        let before = usage(connection, writer.plugin)?;
        let kept = blobs::bytes_here(connection, writer.plugin)?;
        if !staged.are_there() {
            let error = Error::new(code::UNAVAILABLE, "the account was opened again");
            return Err(error.retryable().into());
        }
        for (index, (op, value)) in ops.iter().zip(&values).enumerate() {
            let written = match (op, value) {
                (Op::Put(record), Some(value)) => put(store, writer, record, value, &staged),
                _ => delete(connection, writer.plugin, place_of(op)).map_err(Refused::from),
            };
            written.map_err(|refused| refused.at(index))?;
        }
        if !staged.is_empty() {
            let folder = staged.folder();
            folder.reserve(connection, writer.plugin, kept)?;
        }
        check_usage(connection, writer.plugin, before)?;
        Ok::<_, Refused>(())
    });
    staged.finish(connection);
    // What was written stays written, whatever this meets.
    if let Err(error) = store.folder.tidy(connection) {
        log::warn!("could not remove files no record keeps: {error}");
    }
    written
}

/// The value of each put as it is stored, once all that can be told without
/// reading the tables was checked.
fn values(store: Store<'_>, ops: &[Op], staged: &Staged) -> Result<Vec<Option<String>>, Error> {
    if ops.len() > RECORDS_PER_BATCH {
        return Err(too_large("records", RECORDS_PER_BATCH));
    }
    let mut values = Vec::with_capacity(ops.len());
    let mut bytes = 0;
    for (index, op) in ops.iter().enumerate() {
        let at = place_of(op);
        if account(at)? != store.account {
            return Err(at_op(
                invalid("a batch writes to one account, or to the app"),
                index,
            ));
        }
        let value = match op {
            Op::Put(record) => {
                check_put(record, staged).map_err(|error| at_op(error, index))?;
                let names = record.blobs.keys().map(String::len).sum::<usize>();
                bytes += names + record.source.as_ref().map_or(0, origin_len);
                Some(record.value.to_string())
            }
            // A key that is too long now was not before.
            Op::Delete(_) => None,
        };
        bytes += at.key.len() + value.as_ref().map_or(0, String::len);
        if bytes > BYTES_PER_BATCH {
            return Err(too_large("bytes", BYTES_PER_BATCH));
        }
        values.push(value);
    }
    Ok(values)
}

fn check_put(record: &Record, staged: &Staged) -> Result<(), Error> {
    check_key(&record.at.key)?;
    if record.if_absent && record.if_present {
        return Err(invalid("`if-absent` and `if-present` exclude each other"));
    }
    if record.blobs.len() > FILES_PER_RECORD {
        return Err(invalid("a record keeps at most 16 files"));
    }
    for (name, id) in &record.blobs {
        if name.is_empty() || name.len() > BYTES_PER_FILE_NAME {
            return Err(invalid("the name of a blob has 1 to 64 bytes"));
        }
        if staged.get(id).is_none() {
            return Err(Error::new(
                code::GONE,
                "this instance was given no such blob",
            ));
        }
    }
    shared::check(record)
}

/// A key is any text of 1 to 512 bytes without NUL.
pub(super) fn check_key(key: &str) -> Result<(), Error> {
    match key.is_empty() || key.len() > BYTES_PER_KEY || key.contains('\0') {
        true => Err(invalid("a key has 1 to 512 bytes, and no NUL")),
        false => Ok(()),
    }
}

fn origin_len(origin: &Origin) -> usize {
    let MessageRef { account, chat, id } = &origin.message;
    account.len() + chat.len() + id.len()
}

fn delete(connection: &Connection, plugin: &str, at: &RecordRef) -> Result<(), Error> {
    let (chat, message, ticket, call) = place(connection, &at.owner)?;
    connection
        .prepare_cached(
            "DELETE FROM plugin_records
             WHERE plugin = ?1 AND key = ?2 AND chat = ?3 AND message = ?4
             AND ticket = ?5 AND call = ?6",
        )?
        .execute([plugin, &at.key, &chat, message, ticket, &call])?;
    Ok(())
}

fn put(
    store: Store<'_>,
    writer: &Writer<'_>,
    record: &Record,
    value: &str,
    staged: &Staged,
) -> Result<(), Refused> {
    let connection = store.connection;
    let at = &record.at;
    let (chat, message, ticket, call) = place(connection, &at.owner)?;
    if record.if_absent || record.if_present {
        let there = find(store, writer.plugin, at, (&chat, message, ticket, &call))?;
        match there {
            Some(found) if record.if_absent => {
                return Err(Refused::Exists {
                    op: 0,
                    found: Box::new(found),
                });
            }
            None if record.if_present => {
                return Err(Error::new(code::GONE, "there is no such record any more").into());
            }
            _ => {}
        }
    }
    // Not an upsert: a new row takes the next `seq`.
    delete(connection, writer.plugin, at)?;
    if store.account.is_some() {
        check_owner(connection, &chat, message, &call, writer.began)?;
    }
    if !ticket.is_empty() && !is_held(connection, &chat, ticket)? {
        return Err(Error::new(code::GONE, "it is no longer held").into());
    }
    connection
        .prepare_cached(
            "INSERT INTO plugin_records
                (plugin, key, chat, message, value, ticket, share, state, source, call, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
                iif(?7 IS NULL, NULL, CAST(unixepoch('subsec') * 1000 AS INTEGER)))",
        )?
        .execute(params![
            writer.plugin,
            at.key,
            chat,
            message,
            value,
            ticket,
            record.share,
            record.share.as_ref().map(|_| shared::state(record.state)),
            record
                .source
                .as_ref()
                .map(|origin| json!(origin).to_string()),
            call,
        ])?;
    let seq = connection.last_insert_rowid();
    for (name, id) in &record.blobs {
        if let Some(held) = staged.get(id) {
            blobs::hold(connection, writer.plugin, seq, name, held)?;
        }
    }
    Ok(())
}

fn find(
    store: Store<'_>,
    plugin: &str,
    at: &RecordRef,
    (chat, message, ticket, call): (&str, &str, &str, &str),
) -> Result<Option<Found>, Error> {
    let head = store
        .connection
        .prepare_cached(&format!(
            "SELECT {COLUMNS}, ticket FROM plugin_records
             WHERE plugin = ?1 AND key = ?2 AND chat = ?3 AND message = ?4
             AND ticket = ?5 AND call = ?6"
        ))?
        .query_row([plugin, &at.key, chat, message, ticket, call], Head::of_row)
        .optional()?;
    head.map(|head| head.found(store)).transpose()
}

/// Whether a send is still held in this chat.
fn is_held(connection: &Connection, chat: &str, ticket: &str) -> Result<bool, Error> {
    let exists = "SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE name = 'plugin_tickets')";
    let installed: bool = connection
        .prepare_cached(exists)?
        .query_row([], |row| row.get(0))?;
    Ok(installed
        && connection
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM plugin_tickets WHERE id = ?1 AND chat = ?2)",
            )?
            .query_row([ticket, chat], |row| row.get(0))?)
}

/// One page of the plugin's records in `stores`, ordered by key, then by
/// account (the app first), chat, message, held send and call. `allowed(account, chat)` leaves
/// out the chats the plugin may not see.
///
/// The cursor is the place of the last record, not a count, so what is written
/// between two pages neither repeats a record nor hides one.
pub fn list(
    stores: &[Store<'_>],
    plugin: &str,
    query: &Query,
    mut allowed: impl FnMut(&str, &str) -> bool,
) -> Result<Listed, Error> {
    let (heads, after) = walk(stores, Whose::Own(plugin), query, |store, head| {
        Ok(match store.account {
            Some(account) if !head.chat.is_empty() => allowed(account, &head.chat),
            _ => true,
        })
    })?;
    let records = heads.into_iter().map(|(store, head)| head.found(store));
    Ok(Listed {
        records: records.collect::<Result<_, _>>()?,
        after,
    })
}

/// Which records a list has.
#[derive(Clone, Copy)]
pub(super) enum Whose<'a> {
    Own(&'a str),
    /// Those of a type that others than this plugin share.
    Others {
        kind: &'a str,
        reader: &'a str,
    },
}

impl Whose<'_> {
    /// What tells two records apart that have the same key, chat and message.
    fn last(self) -> &'static str {
        match self {
            Self::Own(_) => "ticket",
            Self::Others { .. } => "plugin",
        }
    }
}

/// The rows of a page and its cursor.
type Walked<'a> = (Vec<(Store<'a>, Head)>, Option<String>);

pub(super) fn walk<'a>(
    stores: &[Store<'a>],
    whose: Whose<'_>,
    query: &Query,
    mut allowed: impl FnMut(Store<'a>, &Head) -> Result<bool, Error>,
) -> Result<Walked<'a>, Error> {
    let after: Option<Cursor> = query
        .after
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| invalid("`after` is not a cursor a list returned"))?
        // One from a list with an earlier prefix starts this one over.
        .filter(|after: &Cursor| after.0 >= query.prefix);
    let account = account_of(query.account.as_deref(), query.owner.as_ref())?;
    let mut read = Vec::with_capacity(stores.len());
    for store in stores {
        if (account.is_none() || store.account == account) && ready(store.connection)? {
            let (sql, bound) = select(*store, whose, query, after.as_ref())?;
            read.push((*store, store.connection.prepare_cached(&sql)?, bound));
        }
    }
    let mut sources = Vec::with_capacity(read.len());
    for (store, statement, bound) in &mut read {
        let mut source = Source {
            store: *store,
            rows: statement.query(params_from_iter(bound.iter()))?,
            head: None,
        };
        source.advance(&query.prefix, &mut allowed)?;
        sources.push(source);
    }

    let limit = query
        .limit
        .unwrap_or(RECORDS_PER_BATCH)
        .clamp(1, RECORDS_PER_BATCH);
    let mut heads: Vec<(Store<'a>, Head)> = Vec::new();
    let mut bytes = 0;
    while let Some(next) = sources
        .iter_mut()
        .filter(|source| source.head.is_some())
        .min_by(|a, b| a.order().cmp(&b.order()))
    {
        let size = next.head.as_ref().map_or(0, Head::len);
        if let Some((store, last)) = heads.last()
            && (heads.len() == limit || bytes + size > BYTES_PER_BATCH)
        {
            let after = Cursor(
                last.key.clone(),
                store.account.map(str::to_owned),
                last.chat.clone(),
                last.message.clone(),
                last.last.clone(),
                last.call.clone(),
            );
            return Ok((heads, Some(json!(after).to_string())));
        }
        bytes += size;
        let Some(head) = next.head.take() else { break };
        heads.push((next.store, head));
        next.advance(&query.prefix, &mut allowed)?;
    }
    Ok((heads, None))
}

/// The place of a record in a list: key, account, chat, message,
/// [`Whose::last`], and the call. What is shared is never of a call.
#[derive(Serialize, Deserialize)]
struct Cursor(
    String,
    Option<String>,
    String,
    String,
    #[serde(default)] String,
    #[serde(default)] String,
);

/// One store's rows from the cursor on, in the list's order.
fn select(
    store: Store<'_>,
    whose: Whose<'_>,
    query: &Query,
    after: Option<&Cursor>,
) -> Result<(String, Vec<String>), Error> {
    let last = whose.last();
    let own = matches!(whose, Whose::Own(_));
    let of_call = if own { ", call" } else { "" };
    let mut sql = format!("SELECT {COLUMNS}, {last} FROM plugin_records WHERE ");
    let mut bound = Vec::new();
    match whose {
        Whose::Own(plugin) => {
            sql.push_str("plugin = ?");
            bound.push(plugin.to_owned());
        }
        Whose::Others { kind, reader } => {
            sql.push_str("share = ? AND plugin <> ?");
            bound.extend([kind.to_owned(), reader.to_owned()]);
        }
    }
    if let Some(owner) = &query.owner {
        let (chat, message, ticket, call) = match store.account {
            Some(_) => place(store.connection, owner)?,
            None => (String::new(), "", "", String::new()),
        };
        sql.push_str(" AND chat = ? AND message = ? AND ticket = ? AND call = ?");
        bound.extend([chat, message.to_owned(), ticket.to_owned(), call]);
    }
    match after {
        None => {
            sql.push_str(" AND key >= ?");
            bound.push(query.prefix.clone());
        }
        Some(Cursor(key, account, chat, message, held, call)) => {
            // Accounts sort between the key and the chat.
            match store.account.cmp(&account.as_deref()) {
                std::cmp::Ordering::Less => sql.push_str(" AND key > ?"),
                std::cmp::Ordering::Greater => sql.push_str(" AND key >= ?"),
                std::cmp::Ordering::Equal => {
                    sql.push_str(&format!(
                        " AND (key, chat, message, {last}{of_call}) > (?, ?, ?, ?{})",
                        if own { ", ?" } else { "" }
                    ));
                }
            }
            bound.push(key.clone());
            if store.account == account.as_deref() {
                bound.extend([chat.clone(), message.clone(), held.clone()]);
                if own {
                    bound.push(call.clone());
                }
            }
        }
    }
    sql.push_str(&format!(" ORDER BY key, chat, message, {last}{of_call}"));
    Ok((sql, bound))
}

struct Source<'s, 'a> {
    store: Store<'a>,
    rows: Rows<'s>,
    head: Option<Head>,
}

/// What [`Head::of_row`] reads, before the column that is the `last` of a
/// place.
const COLUMNS: &str =
    "seq, plugin, key, chat, message, ticket, value, share, state, source, at, call";

/// A row of `plugin_records`.
pub(super) struct Head {
    seq: i64,
    pub plugin: String,
    key: String,
    pub chat: String,
    message: String,
    ticket: String,
    value: String,
    share: Option<String>,
    state: Option<String>,
    source: Option<String>,
    pub at: Option<i64>,
    call: String,
    last: String,
}

impl<'a> Source<'_, 'a> {
    fn advance(
        &mut self,
        prefix: &str,
        allowed: &mut impl FnMut(Store<'a>, &Head) -> Result<bool, Error>,
    ) -> Result<(), Error> {
        self.head = None;
        while let Some(row) = self.rows.next()? {
            let head = Head::of_row(row)?;
            if !head.key.starts_with(prefix) {
                break;
            }
            if allowed(self.store, &head)? {
                self.head = Some(head);
                break;
            }
        }
        Ok(())
    }

    fn order(&self) -> Option<[Option<&str>; 6]> {
        let head = self.head.as_ref()?;
        Some([
            Some(&head.key),
            self.store.account,
            Some(&head.chat),
            Some(&head.message),
            Some(&head.last),
            Some(&head.call),
        ])
    }
}

impl Head {
    fn of_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            seq: row.get(0)?,
            plugin: row.get(1)?,
            key: row.get(2)?,
            chat: row.get(3)?,
            message: row.get(4)?,
            ticket: row.get(5)?,
            value: row.get(6)?,
            share: row.get(7)?,
            state: row.get(8)?,
            source: row.get(9)?,
            at: row.get(10)?,
            call: row.get(11)?,
            last: row.get(12)?,
        })
    }

    fn len(&self) -> usize {
        self.key.len() + self.value.len()
    }

    /// Where a shared record says it was read.
    pub fn origin(&self) -> Result<Option<Origin>, Error> {
        self.source
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| Error::new(code::FAILED, "a stored value is damaged"))
    }

    pub fn found(self, store: Store<'_>) -> Result<Found, Error> {
        let origin = self.origin()?;
        let account = store.account.map(str::to_owned);
        let owner = match account.clone() {
            Some(account) if !self.message.is_empty() => Owner::Message(MessageRef {
                account,
                chat: self.chat,
                id: self.message,
            }),
            Some(account) if !self.ticket.is_empty() => Owner::Ticket(TicketRef {
                account,
                chat: self.chat,
                ticket: self.ticket,
            }),
            Some(account) if !self.call.is_empty() => Owner::Call(CallRef {
                account,
                chat: self.chat,
                call: self.call,
            }),
            Some(account) if !self.chat.is_empty() => Owner::Chat(ChatRef {
                account,
                chat: self.chat,
            }),
            _ => Owner::default(),
        };
        let state = self
            .state
            .map(Value::from)
            .map(serde_json::from_value::<Claim>);
        Ok(Found {
            record: Record {
                at: RecordRef {
                    account,
                    owner,
                    key: self.key,
                },
                value: parse(&self.value)?,
                if_absent: false,
                if_present: false,
                blobs: BTreeMap::new(),
                share: self.share,
                state: state.and_then(Result::ok),
                source: origin,
            },
            files: blobs::of_record(store.connection, store.folder, self.seq)?,
        })
    }
}

pub fn account_of<'a>(
    account: Option<&'a str>,
    owner: Option<&'a Owner>,
) -> Result<Option<&'a str>, Error> {
    let owners = owner.and_then(|owner| match owner {
        Owner::Message(message) => Some(message.account.as_str()),
        Owner::Chat(chat) => Some(&chat.account),
        Owner::Ticket(ticket) => Some(&ticket.account),
        Owner::Call(call) => Some(&call.account),
        Owner::None(_) => None,
    });
    if account.is_some() && owners.is_some() && account != owners {
        return Err(invalid("`account` is not the owner's"));
    }
    Ok(owners.or(account))
}

/// The columns an owner is stored under: chat, message, held send and call. The
/// chat is under the id it goes by now, and a message that stands for a call is
/// the call.
fn place<'a>(
    connection: &Connection,
    owner: &'a Owner,
) -> Result<(String, &'a str, &'a str, String), Error> {
    let no_call = String::new();
    match owner {
        Owner::Message(message) if message.chat.is_empty() || message.id.is_empty() => {
            Err(invalid("a message has a chat and an id"))
        }
        Owner::Chat(chat) if chat.chat.is_empty() => Err(invalid("a chat has an id")),
        Owner::Ticket(ticket) if ticket.chat.is_empty() || ticket.ticket.is_empty() => {
            Err(invalid("a held send has a chat and an id"))
        }
        Owner::Call(call) if call.chat.is_empty() || call.call.is_empty() => {
            Err(invalid("a call has a chat and an id"))
        }
        Owner::Message(message) => {
            let chat = canonical(connection, &message.chat)?;
            Ok(match calls::of_entry(connection, &chat, &message.id)? {
                Some(call) => (chat, "", "", call),
                None => (chat, &message.id, "", no_call),
            })
        }
        Owner::Chat(chat) => Ok((canonical(connection, &chat.chat)?, "", "", no_call)),
        Owner::Ticket(ticket) => Ok((
            canonical(connection, &ticket.chat)?,
            "",
            &ticket.ticket,
            no_call,
        )),
        Owner::Call(call) => Ok((
            canonical(connection, &call.chat)?,
            "",
            "",
            call.call.clone(),
        )),
        Owner::None(_) => Ok((String::new(), "", "", no_call)),
    }
}

pub(super) fn invalid(message: &str) -> Error {
    Error::new(code::INVALID_PARAMS, message)
}

fn too_large(what: &str, limit: usize) -> Error {
    let mut error = Error::new(
        code::TOO_LARGE,
        format!("a batch has at most {limit} {what}"),
    );
    error.0.detail = Some(json!({ "limit": limit }));
    error
}

fn at_op(mut error: Error, index: usize) -> Error {
    error.0.detail = Some(json!({ "op": index }));
    error
}

#[cfg(test)]
pub(super) fn select_for_tests(
    store: Store<'_>,
    whose: Whose<'_>,
    query: &Query,
) -> (String, Vec<String>) {
    let after = query
        .after
        .as_deref()
        .map(|after| serde_json::from_str(after).unwrap());
    select(store, whose, query, after.as_ref()).unwrap()
}
