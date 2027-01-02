//! `schedule.set` and `schedule.due`: a moment a plugin wants to be called at,
//! kept until its handler answered.
//!
//! A schedule is a row: of the account's archive when it names one, and so gone
//! with it, else of the app's database. Its `seq` never comes twice and is the
//! id of the delivery, so whatever happens in between, a plugin can tell that
//! it hears of the same one again.
//!
//! `at` is a moment and nothing else. A clock that is set back makes a schedule
//! wait for that moment again, unless it was already handed out: then it is
//! due whatever the clock says, and one that was answered is gone.
//!
//! A handler that sets its own schedule again, as a daily one does, writes the
//! `next` moment beside the one it answers. So a crash before the answer brings
//! back the same delivery, and the next moment starts with the answer.

use std::collections::BTreeSet;
use std::time::Duration;

use rusqlite::{Connection, params};
use serde_json::json;

use super::store::check_key;
use super::{Error, atomically, check_usage, install, ready, usage};
use crate::plugins::engine::NAMED;
use crate::plugins::types::{ScheduleDue, code};

/// Schedules of a plugin in one database.
pub const PER_PLUGIN: i64 = 500;

/// The longest a timer may run before the clock is looked at again: it may
/// have been set, or the computer have slept.
const LONGEST_PAUSE: Duration = Duration::from_secs(5 * 60);

/// Sets the plugin's schedule of this name to a moment, in Unix milliseconds, or
/// takes it away. `of_account`: the connection is an account's archive.
///
/// Setting it to the moment it already has changes nothing, so one that is
/// late is not doubled by a plugin that sets its schedules at each start. One
/// that was handed out still ends first; taking it away ends it at once.
pub fn set(
    connection: &Connection,
    of_account: bool,
    plugin: &str,
    key: &str,
    at: Option<i64>,
) -> Result<(), Error> {
    check_key(key)?;
    let installed = ready(connection)?;
    if at.is_none() && !installed {
        return Ok(());
    }
    atomically(connection, || {
        if !installed {
            install(connection, of_account)?;
        }
        if at.is_some() {
            let kept = connection
                .prepare_cached(
                    "UPDATE plugin_schedules SET next = nullif(?3, at)
                     WHERE plugin = ?1 AND key = ?2 AND (attempts > 0 OR at = ?3)",
                )?
                .execute(params![plugin, key, at])?;
            if kept > 0 {
                return Ok(());
            }
        }
        let before = usage(connection, plugin)?;
        connection
            .prepare_cached("DELETE FROM plugin_schedules WHERE plugin = ?1 AND key = ?2")?
            .execute([plugin, key])?;
        let Some(at) = at else {
            return Ok(());
        };
        let others: i64 = connection
            .prepare_cached("SELECT COUNT(*) FROM plugin_schedules WHERE plugin = ?1")?
            .query_row([plugin], |row| row.get(0))?;
        if others >= PER_PLUGIN {
            let mut error = Error::new(code::TOO_LARGE, "the plugin has too many schedules");
            error.0.detail = Some(json!({ "limit": PER_PLUGIN }));
            return Err(error);
        }
        connection.execute("UPDATE plugin_counter SET last = last + 1", [])?;
        connection
            .prepare_cached(
                "INSERT INTO plugin_schedules (seq, plugin, key, at)
                 SELECT last, ?1, ?2, ?3 FROM plugin_counter",
            )?
            .execute(params![plugin, key, at])?;
        check_usage(connection, plugin, before)
    })
}

/// One to deliver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Due {
    pub seq: i64,
    pub plugin: String,
    pub key: String,
    pub at: i64,
    pub late_ms: u64,
    /// How often it was handed out before, also by a Parlo that ended.
    pub attempt: u32,
}

impl Due {
    /// The `id` of the delivery, the same each time.
    pub fn id(&self, account: Option<&str>) -> String {
        format!("{NAMED}{}-{}", account.unwrap_or("app"), self.seq)
    }

    pub fn payload(&self, account: Option<&str>) -> ScheduleDue {
        ScheduleDue {
            key: self.key.clone(),
            account: account.map(str::to_owned),
            at: self.at,
            late_ms: self.late_ms,
        }
    }
}

/// The deliveries under way of one database. Whoever writes to it has one.
#[derive(Debug, Default)]
pub struct Schedules {
    /// Handed out and not answered.
    out: BTreeSet<i64>,
    /// Answered, and still in the table.
    over: BTreeSet<i64>,
}

impl Schedules {
    /// What to deliver now, the earliest first and at most `room`. Each is on
    /// the disk as handed out before this answers. `may` leaves out a plugin
    /// that is off: its schedules wait, and come late.
    ///
    /// For an account, not before `app.started` was sent for it.
    pub fn due(
        &mut self,
        connection: &Connection,
        now: i64,
        room: usize,
        mut may: impl FnMut(&str) -> bool,
    ) -> Result<Vec<Due>, Error> {
        self.strike(connection)?;
        if !ready(connection)? {
            return Ok(Vec::new());
        }
        let mut due = Vec::new();
        {
            let mut statement = connection.prepare_cached(
                "SELECT seq, plugin, key, at, attempts FROM plugin_schedules
                 WHERE at <= ?1 OR attempts > 0 ORDER BY at, seq",
            )?;
            let mut rows = statement.query([now])?;
            while due.len() < room
                && let Some(row) = rows.next()?
            {
                let one = Due {
                    seq: row.get(0)?,
                    plugin: row.get(1)?,
                    key: row.get(2)?,
                    at: row.get(3)?,
                    late_ms: now.saturating_sub(row.get(3)?).try_into().unwrap_or(0),
                    attempt: row.get(4)?,
                };
                if !self.out.contains(&one.seq) && may(&one.plugin) {
                    due.push(one);
                }
            }
        }
        if !due.is_empty() {
            atomically(connection, || {
                let mut handed = connection.prepare_cached(
                    "UPDATE plugin_schedules SET attempts = attempts + 1 WHERE seq = ?1",
                )?;
                for one in &due {
                    handed.execute([one.seq])?;
                }
                Ok::<_, Error>(())
            })?;
            self.out.extend(due.iter().map(|one| one.seq));
        }
        Ok(due)
    }

    /// The handler answered, or its plugin will never: an error is an answer
    /// too. The schedule goes, or waits for the next moment it was set to
    /// meanwhile, as another one.
    pub fn ended(&mut self, connection: &Connection, seq: i64) {
        if self.out.remove(&seq) {
            self.over.insert(seq);
        }
        // Else the next look at the table does it.
        let _ = self.strike(connection);
    }

    /// It did not get there: the plugin was turned off, or its account closed.
    /// It is due again as soon as it may be.
    pub fn interrupted(&mut self, seq: i64) {
        self.out.remove(&seq);
    }

    fn strike(&mut self, connection: &Connection) -> Result<(), Error> {
        if !self.over.is_empty() {
            if ready(connection)? {
                atomically(connection, || {
                    for seq in &self.over {
                        connection.execute("UPDATE plugin_counter SET last = last + 1", [])?;
                        connection
                            .prepare_cached(
                                "UPDATE plugin_schedules SET at = next, next = NULL, attempts = 0,
                                    seq = (SELECT last FROM plugin_counter)
                                 WHERE seq = ?1 AND next IS NOT NULL",
                            )?
                            .execute([seq])?;
                        connection
                            .prepare_cached("DELETE FROM plugin_schedules WHERE seq = ?1")?
                            .execute([seq])?;
                    }
                    Ok::<_, Error>(())
                })?;
            }
            self.over.clear();
        }
        Ok(())
    }

    /// How long to wait before asking for [`Self::due`] again; `None` while
    /// there is nothing to wait for but another [`set`].
    pub fn pause(
        &self,
        connection: &Connection,
        now: i64,
        mut may: impl FnMut(&str) -> bool,
    ) -> Result<Option<Duration>, Error> {
        if !ready(connection)? {
            return Ok(None);
        }
        let mut statement = connection.prepare_cached(
            "SELECT seq, plugin, iif(attempts > 0, ?1, at) AS due FROM plugin_schedules
             ORDER BY due",
        )?;
        let mut rows = statement.query([now])?;
        while let Some(row) = rows.next()? {
            if !self.out.contains(&row.get(0)?) && may(&row.get::<_, String>(1)?) {
                let left = row.get::<_, i64>(2)?.saturating_sub(now);
                let left = Duration::from_millis(left.try_into().unwrap_or(0));
                return Ok(Some(left.min(LONGEST_PAUSE)));
            }
        }
        Ok(None)
    }
}

/// `app.started`: once a launch for each account, when its archive opens.
#[derive(Debug, Default)]
pub struct Launch(BTreeSet<String>);

impl Launch {
    /// The archive of this account is open, its plugin data settled and its
    /// locked chats known. Whether to send the event now; an account that
    /// closes and opens again got it.
    pub fn opened(&mut self, account: &str) -> bool {
        self.0.insert(account.to_owned())
    }
}
