//! Records: what `store.get`, `store.list` and `store.batch` do.

use rusqlite::{Connection, OptionalExtension, Rows, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::settings::parse;
use super::{
    Error, Writer, atomically, canonical, check_owner, check_usage, install, ready, usage,
};
use crate::plugins::types::{
    ChatRef, MessageRef, Op, Owner, Page, Query, Record, RecordRef, TicketRef, code,
};

pub const RECORDS_PER_BATCH: usize = 500;
/// Keys and values of one batch, and of one page of a list.
pub const BYTES_PER_BATCH: usize = 1024 * 1024;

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
    let (chat, message, ticket) = place(store.connection, &at.owner)?;
    let value: Option<String> = store
        .connection
        .prepare_cached(
            "SELECT value FROM plugin_records
             WHERE plugin = ?1 AND key = ?2 AND chat = ?3 AND message = ?4
             AND ticket = ?5 AND call = ''",
        )?
        .query_row([plugin, &at.key, &chat, message, ticket], |row| row.get(0))
        .optional()?;
    value.as_deref().map(parse).transpose()
}

/// Puts and deletes, all or none. A put for a chat or message that was removed
/// fails with `gone`; deleting what is not there is not an error. `detail.op`
/// is the index of the operation that failed.
pub fn batch(store: Store<'_>, writer: &Writer<'_>, ops: &[Op]) -> Result<(), Error> {
    let connection = store.connection;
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
        if at.key.is_empty() {
            return Err(at_op(invalid("a record needs a key"), index));
        }
        let value = match op {
            Op::Put(record) => Some(record.value.to_string()),
            Op::Delete(_) => None,
        };
        bytes += at.key.len() + value.as_ref().map_or(0, String::len);
        if bytes > BYTES_PER_BATCH {
            return Err(too_large("bytes", BYTES_PER_BATCH));
        }
        values.push(value);
    }
    let installed = ready(connection)?;
    if values.iter().all(Option::is_none) && !installed {
        return Ok(());
    }
    atomically(connection, || {
        if !installed {
            install(connection, store.account.is_some())?;
        }
        let before = usage(connection, writer.plugin)?;
        for (index, (op, value)) in ops.iter().zip(&values).enumerate() {
            write(connection, writer, place_of(op), value.as_deref())
                .map_err(|error| at_op(error, index))?;
        }
        check_usage(connection, writer.plugin, before)
    })
}

fn write(
    connection: &Connection,
    writer: &Writer<'_>,
    at: &RecordRef,
    value: Option<&str>,
) -> Result<(), Error> {
    let (chat, message, ticket) = place(connection, &at.owner)?;
    // Not an upsert: a new row takes the next `seq`.
    connection
        .prepare_cached(
            "DELETE FROM plugin_records
             WHERE plugin = ?1 AND key = ?2 AND chat = ?3 AND message = ?4
             AND ticket = ?5 AND call = ''",
        )?
        .execute([writer.plugin, &at.key, &chat, message, ticket])?;
    let Some(value) = value else {
        return Ok(());
    };
    if account(at)?.is_some() {
        check_owner(connection, &chat, message, writer.began)?;
    }
    if !ticket.is_empty() && !is_held(connection, &chat, ticket)? {
        return Err(Error::new(code::GONE, "it is no longer held"));
    }
    connection
        .prepare_cached(
            "INSERT INTO plugin_records (plugin, key, chat, message, value, ticket)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute([writer.plugin, &at.key, &chat, message, value, ticket])?;
    Ok(())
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
/// account (the app first), chat, message and held send. `allowed(account, chat)` leaves
/// out the chats the plugin may not see.
///
/// The cursor is the place of the last record, not a count, so what is written
/// between two pages neither repeats a record nor hides one.
pub fn list(
    stores: &[Store<'_>],
    plugin: &str,
    query: &Query,
    mut allowed: impl FnMut(&str, &str) -> bool,
) -> Result<Page, Error> {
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
            let (sql, bound) = select(*store, plugin, query, after.as_ref())?;
            read.push((store.account, store.connection.prepare_cached(&sql)?, bound));
        }
    }
    let mut sources = Vec::with_capacity(read.len());
    for (account, statement, bound) in &mut read {
        let mut source = Source {
            account: *account,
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
    let mut page = Page {
        records: Vec::new(),
        after: None,
    };
    let mut bytes = 0;
    let mut last = None;
    while let Some(next) = sources
        .iter_mut()
        .filter(|source| source.head.is_some())
        .min_by(|a, b| a.order().cmp(&b.order()))
    {
        let size = next.head.as_ref().map_or(0, Head::len);
        if page.records.len() == limit || (last.is_some() && bytes + size > BYTES_PER_BATCH) {
            page.after = last.map(|cursor: Cursor| json!(cursor).to_string());
            break;
        }
        bytes += size;
        let Some(head) = next.head.take() else { break };
        page.records.push(head.record(next.account)?);
        last = Some(Cursor(
            head.key,
            next.account.map(str::to_owned),
            head.chat,
            head.message,
            head.ticket,
        ));
        next.advance(&query.prefix, &mut allowed)?;
    }
    Ok(page)
}

/// The place of a record in a list: key, account, chat, message, held send.
#[derive(Serialize, Deserialize)]
struct Cursor(
    String,
    Option<String>,
    String,
    String,
    #[serde(default)] String,
);

/// One store's rows from the cursor on, in the list's order.
fn select(
    store: Store<'_>,
    plugin: &str,
    query: &Query,
    after: Option<&Cursor>,
) -> Result<(String, Vec<String>), Error> {
    let mut bound = vec![plugin.to_owned()];
    let mut sql = "SELECT key, chat, message, value, ticket FROM plugin_records
         WHERE plugin = ? AND call = ''"
        .to_owned();
    if let Some(owner) = &query.owner {
        let (chat, message, ticket) = match store.account {
            Some(_) => place(store.connection, owner)?,
            None => (String::new(), "", ""),
        };
        sql.push_str(" AND chat = ? AND message = ? AND ticket = ?");
        bound.extend([chat, message.to_owned(), ticket.to_owned()]);
    }
    match after {
        None => {
            sql.push_str(" AND key >= ?");
            bound.push(query.prefix.clone());
        }
        Some(Cursor(key, account, chat, message, ticket)) => {
            // Accounts sort between the key and the chat.
            match store.account.cmp(&account.as_deref()) {
                std::cmp::Ordering::Less => sql.push_str(" AND key > ?"),
                std::cmp::Ordering::Greater => sql.push_str(" AND key >= ?"),
                std::cmp::Ordering::Equal => {
                    sql.push_str(" AND (key, chat, message, ticket) > (?, ?, ?, ?)");
                }
            }
            bound.push(key.clone());
            if store.account == account.as_deref() {
                bound.extend([chat.clone(), message.clone(), ticket.clone()]);
            }
        }
    }
    sql.push_str(" ORDER BY key, chat, message, ticket");
    Ok((sql, bound))
}

struct Source<'a> {
    account: Option<&'a str>,
    rows: Rows<'a>,
    head: Option<Head>,
}

struct Head {
    key: String,
    chat: String,
    message: String,
    value: String,
    ticket: String,
}

impl Source<'_> {
    fn advance(
        &mut self,
        prefix: &str,
        allowed: &mut impl FnMut(&str, &str) -> bool,
    ) -> Result<(), Error> {
        self.head = None;
        while let Some(row) = self.rows.next()? {
            let key: String = row.get(0)?;
            if !key.starts_with(prefix) {
                break;
            }
            let chat: String = row.get(1)?;
            if let Some(account) = self.account
                && !chat.is_empty()
                && !allowed(account, &chat)
            {
                continue;
            }
            self.head = Some(Head {
                key,
                chat,
                message: row.get(2)?,
                value: row.get(3)?,
                ticket: row.get(4)?,
            });
            break;
        }
        Ok(())
    }

    fn order(&self) -> Option<(&str, Option<&str>, &str, &str, &str)> {
        let head = self.head.as_ref()?;
        Some((
            &head.key,
            self.account,
            &head.chat,
            &head.message,
            &head.ticket,
        ))
    }
}

impl Head {
    fn len(&self) -> usize {
        self.key.len() + self.value.len()
    }

    fn record(&self, account: Option<&str>) -> Result<Record, Error> {
        let owner = match account {
            Some(account) if !self.message.is_empty() => Owner::Message(MessageRef {
                account: account.to_owned(),
                chat: self.chat.clone(),
                id: self.message.clone(),
            }),
            Some(account) if !self.ticket.is_empty() => Owner::Ticket(TicketRef {
                account: account.to_owned(),
                chat: self.chat.clone(),
                ticket: self.ticket.clone(),
            }),
            Some(account) if !self.chat.is_empty() => Owner::Chat(ChatRef {
                account: account.to_owned(),
                chat: self.chat.clone(),
            }),
            _ => Owner::default(),
        };
        Ok(Record {
            at: RecordRef {
                account: account.map(str::to_owned),
                owner,
                key: self.key.clone(),
            },
            value: parse(&self.value)?,
        })
    }
}

fn account_of<'a>(
    account: Option<&'a str>,
    owner: Option<&'a Owner>,
) -> Result<Option<&'a str>, Error> {
    let owners = owner.and_then(|owner| match owner {
        Owner::Message(message) => Some(message.account.as_str()),
        Owner::Chat(chat) => Some(&chat.account),
        Owner::Ticket(ticket) => Some(&ticket.account),
        Owner::None(_) => None,
    });
    if account.is_some() && owners.is_some() && account != owners {
        return Err(invalid("`account` is not the owner's"));
    }
    Ok(owners.or(account))
}

/// The columns an owner is stored under, its chat under the id it goes by now.
fn place<'a>(
    connection: &Connection,
    owner: &'a Owner,
) -> Result<(String, &'a str, &'a str), Error> {
    match owner {
        Owner::Message(message) if message.chat.is_empty() || message.id.is_empty() => {
            Err(invalid("a message has a chat and an id"))
        }
        Owner::Chat(chat) if chat.chat.is_empty() => Err(invalid("a chat has an id")),
        Owner::Ticket(ticket) if ticket.chat.is_empty() || ticket.ticket.is_empty() => {
            Err(invalid("a held send has a chat and an id"))
        }
        Owner::Message(message) => Ok((canonical(connection, &message.chat)?, &message.id, "")),
        Owner::Chat(chat) => Ok((canonical(connection, &chat.chat)?, "", "")),
        Owner::Ticket(ticket) => Ok((canonical(connection, &ticket.chat)?, "", &ticket.ticket)),
        Owner::None(_) => Ok((String::new(), "", "")),
    }
}

fn invalid(message: &str) -> Error {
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
    plugin: &str,
    query: &Query,
) -> (String, Vec<String>) {
    let after = query
        .after
        .as_deref()
        .map(|after| serde_json::from_str(after).unwrap());
    select(store, plugin, query, after.as_ref()).unwrap()
}
