//! The user's limits for what plugins send without a click, counted from what
//! was handed over in the last 24 hours. What waits for one goes on by itself
//! when an older send leaves that window.

use rusqlite::{Connection, OptionalExtension, Result, params};

use super::DAY;
use super::ticket::{Quote, Ticket};
use crate::plugins::types::BlockedBy;

/// In any 24 hours, for one account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    /// Messages of this plugin.
    pub sends: u32,
    /// Messages of this plugin to one chat.
    pub sends_to_chat: u32,
    /// Chats where nobody wrote lately, for all plugins together.
    pub cold_chats: u32,
    /// The user stopped every plugin's sends.
    pub paused: bool,
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            sends: 200,
            sends_to_chat: 60,
            cold_chats: 20,
            paused: false,
        }
    }
}

/// A limit that is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    pub by: BlockedBy,
    /// When there is room again, unless only the user makes it.
    pub until: Option<i64>,
}

/// Whether nobody in a chat wrote in the last 24 hours. In a group only the
/// answer to somebody's message is welcome.
pub(super) fn is_cold(connection: &Connection, ticket: &Ticket, at: i64) -> Result<bool> {
    let answered = ticket.quote.as_ref().map(|quote: &Quote| quote.id.as_str());
    if ticket.chat.ends_with("@g.us") && answered.is_none() {
        return Ok(true);
    }
    let message = answered.filter(|_| ticket.chat.ends_with("@g.us"));
    super::store::heard(connection, &ticket.chat, message, (at - DAY) / 1000).map(|heard| !heard)
}

/// What a send without a click waits for, if a limit holds it.
pub(super) fn holds(
    connection: &Connection,
    caps: Caps,
    plugin: &str,
    chat: &str,
    cold: bool,
    at: i64,
) -> Result<Option<Held>> {
    let held = |by, until| Ok(Some(Held { by, until }));
    if caps.paused {
        return held(BlockedBy::Paused, None);
    }
    let since = at - DAY;
    // The one that has to leave the window before another may go.
    let own = |limit: u32, chat: Option<&str>| {
        nth(
            connection,
            limit,
            "SELECT at FROM plugin_sent WHERE at > ?1 AND plugin = ?2 AND chat = ifnull(?3, chat)
             ORDER BY at DESC LIMIT 1 OFFSET ?4",
            params![since, plugin, chat, limit.saturating_sub(1)],
        )
    };
    let mut until = own(caps.sends, None)?;
    until = until.max(own(caps.sends_to_chat, Some(chat))?);
    if let Some(until) = until {
        return held(BlockedBy::PluginCap, until.free());
    }
    if cold {
        let limit = caps.cold_chats;
        let others = nth(
            connection,
            limit,
            "SELECT max(at) FROM plugin_sent WHERE at > ?1 AND cold AND chat <> ?2
             GROUP BY chat ORDER BY 1 DESC LIMIT 1 OFFSET ?3",
            params![since, chat, limit.saturating_sub(1)],
        )?;
        let known: bool = connection
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM plugin_sent WHERE at > ?1 AND cold AND chat = ?2)",
            )?
            .query_row(params![since, chat], |row| row.get(0))?;
        if let Some(until) = others.filter(|_| !known) {
            return held(BlockedBy::ColdChats, until.free());
        }
    }
    Ok(None)
}

/// When a full limit has room again. The later one counts.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Until {
    At(i64),
    /// The user allows none.
    Never,
}

impl Until {
    fn free(self) -> Option<i64> {
        match self {
            Self::At(at) => Some(at + DAY),
            Self::Never => None,
        }
    }
}

fn nth(
    connection: &Connection,
    limit: u32,
    query: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Option<Until>> {
    if limit == 0 {
        return Ok(Some(Until::Never));
    }
    let mut query = connection.prepare_cached(query)?;
    let at: Option<i64> = query.query_row(params, |row| row.get(0)).optional()?;
    Ok(at.map(Until::At))
}
