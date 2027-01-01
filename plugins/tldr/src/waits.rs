//! Audios that wait for a transcript. It comes without an event, so each is
//! looked at a few times.
//!
//! Each has a record of its own, which goes with its message, and one schedule
//! of the account is for the next look at any of them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parlo_plugin::types::{Error, MessageRef, Op, Owner, Query, Record, RecordRef, Schedule};
use parlo_plugin::{Level, chats, log, schedule, store};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Outcome, work};

const WAITING: &str = "waiting";
/// Looks at one audio: for about 40 minutes, each wait twice the one before.
const LOOKS: u32 = 7;
const FIRST_WAIT: Duration = Duration::from_secs(20);
/// Audios of one account that wait. Past this the oldest are let go at the next
/// look.
const MOST: usize = 400;
/// Those due a little later are looked at too, not each in its own delivery.
const TOGETHER_MS: i64 = 5_000;
/// When to look again if something fails before the next look is set.
const AFTER_A_FAILURE_MS: i64 = 60_000;
/// Summaries in one delivery, which may take 10 minutes.
const SUMMARIES: usize = 5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Wait {
    /// In Unix milliseconds, as the next one.
    arrived: i64,
    due: i64,
    /// How many looks there were since it arrived.
    looks: u32,
}

impl Wait {
    fn new(now: i64) -> Self {
        Self {
            arrived: now,
            due: now + pause(0),
            looks: 0,
        }
    }

    /// After another look; none when that is the last.
    fn next(&self, now: i64) -> Option<Self> {
        let looks = self.looks + 1;
        (looks < LOOKS).then(|| Self {
            due: now + pause(looks),
            looks,
            ..*self
        })
    }
}

fn pause(looks: u32) -> i64 {
    (FIRST_WAIT * 2_u32.pow(looks)).as_millis() as i64
}

thread_local! {
    /// What the schedule of an account is set to, as far as this instance knows.
    /// Many audios can arrive at once, and only the first needs to set it.
    static NEXT: RefCell<HashMap<String, i64>> = RefCell::default();
}

/// A long audio arrived that has no transcript.
pub async fn add(message: &MessageRef) -> Result<(), Error> {
    let wait = Wait::new(now());
    store::batch(vec![put(message, &wait)]).await?;
    let next = NEXT.with_borrow(|next| next.get(&message.account).copied());
    match next {
        // One in the past is over, or went with an account that was unlinked.
        Some(next) if (now()..=wait.due).contains(&next) => Ok(()),
        _ => look_next(&message.account).await,
    }
}

/// Sets the schedules again, which may have been lost while the plugin failed.
pub async fn resume() -> Result<(), Error> {
    for account in chats::accounts().await? {
        if let Err(error) = look_next(&account.account).await {
            log(Level::Warn, &format!("no next look: {}", error.code));
        }
    }
    Ok(())
}

/// Looks at those that are due.
pub async fn look(account: &str) -> Result<(), Error> {
    NEXT.with_borrow_mut(|next| next.remove(account));
    let now = now();
    let waiting = listed(account).await?;
    if waiting.is_empty() {
        return Ok(());
    }
    // The schedule that brought this is over, and the audios have no other.
    if let Err(error) = set_schedule(account, now + AFTER_A_FAILURE_MS).await {
        log(Level::Warn, &format!("no next look yet: {}", error.code));
    }
    let (extra, mut due) = split(waiting);
    for (message, _) in &extra {
        remove(message).await;
    }
    due.retain(|(_, wait)| wait.due <= now + TOGETHER_MS);
    let mut summaries = 0;
    for (message, wait) in due {
        if summaries == SUMMARIES {
            break;
        }
        // Before the look, so that one that ends the instance is not for ever.
        let next = wait.next(now);
        let op = next.map_or_else(|| delete(&message), |next| put(&message, &next));
        let outcome = match store::batch(vec![op]).await {
            Ok(()) => work(&message, false).await,
            Err(error) => Err(error),
        };
        match outcome {
            // Not finished: it waits for the next look, if there is one.
            Ok(Outcome::NoTranscript | Outcome::Joined) => continue,
            Ok(Outcome::Nothing) => {}
            Ok(_) => summaries += 1,
            Err(error) => {
                log(Level::Warn, &format!("no look at an audio: {}", error.code));
                continue;
            }
        }
        remove(&message).await;
    }
    look_next(account).await
}

/// Sets the schedule to the first that is due.
async fn look_next(account: &str) -> Result<(), Error> {
    let mut set = None;
    loop {
        let first = listed(account)
            .await?
            .iter()
            .map(|(_, wait)| wait.due)
            .min();
        // One may have arrived while the schedule was set.
        let Some(due) = first.filter(|_| first != set) else {
            return Ok(());
        };
        set = first;
        set_schedule(account, due.max(now() + 1_000)).await?;
    }
}

async fn set_schedule(account: &str, at: i64) -> Result<(), Error> {
    schedule::set(&Schedule {
        key: WAITING.to_owned(),
        account: Some(account.to_owned()),
        at: Some(at),
    })
    .await?;
    NEXT.with_borrow_mut(|next| next.insert(account.to_owned(), at));
    Ok(())
}

/// [`all`], or a look later when the records cannot be read now.
async fn listed(account: &str) -> Result<Waiting, Error> {
    let waiting = all(account).await;
    if waiting.is_err() {
        set_schedule(account, now() + AFTER_A_FAILURE_MS).await?;
    }
    waiting
}

/// One that cannot be removed now is looked at again, a few times at most.
async fn remove(message: &MessageRef) {
    if let Err(error) = store::batch(vec![delete(message)]).await {
        log(
            Level::Warn,
            &format!("an audio still waits: {}", error.code),
        );
    }
}

type Waiting = Vec<(MessageRef, Wait)>;

async fn all(account: &str) -> Result<Waiting, Error> {
    let mut query = Query {
        account: Some(account.to_owned()),
        prefix: WAITING.to_owned(),
        ..Query::default()
    };
    let mut waiting = Vec::new();
    loop {
        let page = store::list(&query).await?;
        waiting.extend(page.records.into_iter().filter_map(|record| {
            let Owner::Message(message) = record.at.owner else {
                return None;
            };
            Some((message, serde_json::from_value(record.value).ok()?))
        }));
        query.after = page.after;
        if query.after.is_none() {
            return Ok(waiting);
        }
    }
}

/// The oldest, past [`MOST`], and the others.
fn split(mut waiting: Waiting) -> (Waiting, Waiting) {
    waiting.sort_by_key(|(_, wait)| wait.arrived);
    let others = waiting.split_off(waiting.len().saturating_sub(MOST));
    (waiting, others)
}

fn at(message: &MessageRef) -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::Message(message.clone()),
        key: WAITING.to_owned(),
    }
}

fn put(message: &MessageRef, wait: &Wait) -> Op {
    Op::Put(Record::new(at(message), json!(wait)))
}

fn delete(message: &MessageRef) -> Op {
    Op::Delete(at(message))
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_end() {
        let first = Wait::new(0);
        let waits = std::iter::successors(Some(first), |wait| wait.next(wait.due));
        let due: Vec<i64> = waits.map(|wait| wait.due / 1000).collect();
        assert_eq!(due, [20, 60, 140, 300, 620, 1260, 2540]);
    }

    #[test]
    fn past_the_limit_the_oldest_are_let_go() {
        let message = |id: i64| MessageRef {
            account: "1".into(),
            chat: "ana".into(),
            id: id.to_string(),
        };
        let waiting = |many: i64| {
            let newest_first = (0..many).rev();
            newest_first
                .map(|at| (message(at), Wait::new(at)))
                .collect::<Vec<_>>()
        };
        assert!(split(waiting(3)).0.is_empty());
        assert!(split(waiting(MOST as i64)).0.is_empty());
        let (extra, others) = split(waiting(MOST as i64 + 2));
        let extra: Vec<_> = extra.into_iter().map(|(message, _)| message).collect();
        assert_eq!(extra, [message(0), message(1)]);
        assert_eq!((others.len(), &others[0].0), (MOST, &message(2)));
    }
}
