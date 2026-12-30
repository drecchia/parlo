//! Records of one plugin that others may read. A shared record is a record of
//! its writer in every other way: only the writer changes or deletes it, and it
//! goes with its chat or message.
//!
//! What a plugin reads here is checked with its own permissions, and with those
//! of the writer where the record names no chat: it can say what the writer saw.

use rusqlite::Connection;
use serde::Deserialize;
use serde_json::Value;

use super::store::{Found, Store, Whose, invalid, walk};
use super::{Error, canonical, ready};
use crate::plugins::authorize::{Grant, Scope};
use crate::plugins::types::{
    self, Claim, Owner, Query, Record, SharedPage, SharedRecord, SharedTranscript, Source, code,
};

/// A type Parlo knows. It only ever gains optional fields: a new meaning is a
/// new name.
pub struct Kind {
    pub name: &'static str,
    /// What its reader needs beside, because the content came from there.
    pub needs: &'static str,
    fits: fn(&Value) -> bool,
    pub words: Words,
}

/// What a person reads of a type, whose name says nothing to them. Source
/// strings, each a whole sentence: the words around the type agree with it in
/// other languages.
pub struct Words {
    /// The permissions, on the consent page.
    pub provides: &'static str,
    pub consumes: &'static str,
    /// The plugin at the other end, `{plugin}`, seen from the one that makes
    /// the records and from the one that reads them.
    pub read_by: &'static str,
    pub made_by: &'static str,
}

pub const KINDS: [Kind; 1] = [Kind {
    name: "parlo.transcript",
    needs: "messages:read",
    fits: |value| SharedTranscript::deserialize(value).is_ok(),
    words: Words {
        provides: "Let the other plugins you turn on read the transcriptions of voice messages it makes",
        consumes: "Read the transcriptions of voice messages that other plugins make",
        read_by: "{plugin} reads the transcriptions of voice messages this one makes",
        made_by: "This one reads the transcriptions of voice messages {plugin} makes",
    },
}];

pub fn kind(name: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.name == name)
}

/// Each of the texts that name a message.
const BYTES_PER_ID: usize = 256;

/// What a put says of sharing. That the manifest `provides` the type is asked
/// before.
pub(super) fn check(record: &Record) -> Result<(), Error> {
    let Some(share) = &record.share else {
        return match record.state.is_some() || record.source.is_some() {
            true => Err(invalid("`state` and `source` are a shared record's")),
            false => Ok(()),
        };
    };
    let kind = kind(share).ok_or_else(|| invalid("Parlo knows no such type of record"))?;
    if !(kind.fits)(&record.value) {
        return Err(invalid("the value is not what its type asks for"));
    }
    if !record.blobs.is_empty() {
        return Err(invalid("a shared record keeps no files"));
    }
    if matches!(record.at.owner, Owner::Ticket(_)) {
        return Err(invalid("a held send is its plugin's own"));
    }
    if let Some(Source { message, .. }) = &record.source {
        let ids = [&message.account, &message.chat, &message.id];
        if ids
            .iter()
            .any(|id| id.is_empty() || id.len() > BYTES_PER_ID)
        {
            return Err(invalid("the source is no message"));
        }
    }
    Ok(())
}

pub(super) fn state(claim: Option<Claim>) -> &'static str {
    match claim {
        None | Some(Claim::Read) => "read",
        Some(Claim::Unread) => "unread",
        Some(Claim::Doubt) => "doubt",
    }
}

/// Who asks for the shared records of others, and what the host knows of it.
pub struct Reader<'a> {
    pub plugin: &'a str,
    pub grant: &'a Grant,
    /// Whether it may see this chat of this account now.
    pub sees: &'a dyn Fn(&str, &str) -> bool,
    /// The writer; none for one this reader is kept apart from, which nothing
    /// in Parlo does yet.
    pub writer: &'a dyn Fn(&str) -> Option<Author>,
}

/// The writer of a shared record.
#[derive(Clone, Debug, PartialEq)]
pub struct Author {
    /// Whether it is on.
    pub active: bool,
    /// What the user gave it, also while it is off. Of one that is not known
    /// any more, nothing without a chat is shown.
    pub grant: Option<Grant>,
}

/// One page of the records of type `kind` that other plugins share, in the order
/// of [`super::store::list`] and then by writer. That the manifest `consumes`
/// the type is asked before.
///
/// A record whose source this reader may not see is left out, and so is one
/// whose source is gone. `stores` has every account the reader is enabled for,
/// whatever the query asks: a source may be in another than the record.
pub fn list(
    stores: &[Store<'_>],
    reader: &Reader<'_>,
    kind: &Kind,
    query: &Query,
) -> Result<SharedPage, Error> {
    if !reader.grant.consent.capabilities.contains(kind.needs) {
        return Err(Error::new(
            code::CAPABILITY_DENIED,
            format!("records of this type need {:?}", kind.needs),
        ));
    }
    let whose = Whose::Others {
        kind: kind.name,
        reader: reader.plugin,
    };
    let (heads, after) = walk(stores, whose, query, |store, head| {
        let Some(author) = (reader.writer)(&head.plugin) else {
            return Ok(false);
        };
        let seen = match store.account {
            Some(account) if !head.chat.is_empty() => (reader.sees)(account, &head.chat),
            _ => author
                .grant
                .is_some_and(|writer| covers(reader.grant, &writer, store.account)),
        };
        Ok(seen
            && match head.origin()? {
                Some(source) => sees_source(stores, reader, &source)?,
                None => true,
            })
    })?;
    let mut records = Vec::with_capacity(heads.len());
    for (store, head) in heads {
        let writer = head.plugin.clone();
        let at = head.at.unwrap_or_default();
        // It keeps no files.
        let Found { record, .. } = head.found(store)?;
        records.push(SharedRecord {
            active: (reader.writer)(&writer).is_some_and(|author| author.active),
            record,
            writer,
            at,
        });
    }
    Ok(SharedPage { records, after })
}

/// Whether all that the writer may have seen, of this account or, with none, of
/// each of its accounts, is also the reader's to see.
pub fn covers(reader: &Grant, writer: &Grant, account: Option<&str>) -> bool {
    let whole = |account: &str| match &reader.scope {
        Scope::EveryAccount => true,
        Scope::Accounts(accounts) => accounts.contains(account),
        Scope::Chats(_) => false,
    };
    (reader.locked_chats || !writer.locked_chats)
        && match (account, &writer.scope) {
            (Some(account), _) => whole(account),
            (None, Scope::EveryAccount) => reader.scope == Scope::EveryAccount,
            (None, Scope::Accounts(accounts)) => accounts.iter().all(|account| whole(account)),
            (None, Scope::Chats(chats)) => chats.keys().all(|account| whole(account)),
        }
}

fn sees_source(
    stores: &[Store<'_>],
    reader: &Reader<'_>,
    Source { message, .. }: &Source,
) -> Result<bool, Error> {
    let types::MessageRef { account, chat, id } = message;
    let Some(store) = stores
        .iter()
        .find(|store| store.account == Some(account.as_str()))
    else {
        return Ok(false);
    };
    // Its privacy id may have become a number since.
    let chat = canonical(store.connection, chat)?;
    Ok((reader.sees)(account, &chat) && is_there(store.connection, &chat, id)?)
}

fn is_there(connection: &Connection, chat: &str, id: &str) -> Result<bool, Error> {
    ready(connection)?;
    Ok(connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2)")?
        .query_row([chat, id], |row| row.get(0))?)
}
