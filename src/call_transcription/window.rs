//! What the window knows of call transcription: each account's records, the
//! recording of the call on screen, and the "Recorded calls" list.

use std::collections::HashMap;
use std::sync::Arc;

use super::store::Listed;
use super::{Record, Recording, WorkerConfig};
use crate::model::{AccountId, CALL_ENTRY_PREFIX, CALL_ENTRY_WINDOW, ChatId, Message};

/// One account's records, by chat, shared with the views without copying.
pub type Records = Arc<HashMap<ChatId, Vec<Record>>>;

/// The "Recorded calls" list of one chat.
#[derive(Clone, Debug)]
pub struct Listing {
    pub account: AccountId,
    pub chat: ChatId,
    pub title: String,
    /// `None` until the worker has read the folder.
    pub calls: Option<Vec<Listed>>,
}

#[derive(Default)]
pub struct WindowState {
    /// Whether the provider's key is in the keyring.
    pub key_set: bool,
    /// Whether the warning shown before turning recording on is open.
    pub confirming: bool,
    /// The call being recorded: its account, generation and state.
    pub recording: Option<(AccountId, u64, Recording)>,
    records: HashMap<AccountId, Records>,
    /// What each account's worker was last told.
    sent: HashMap<AccountId, WorkerConfig>,
    pub listing: Option<Listing>,
}

impl WindowState {
    /// The window's state at start, knowing whether a key is saved.
    pub fn new(key_set: bool) -> Self {
        Self {
            key_set,
            ..Self::default()
        }
    }

    /// Whether this account's worker must hear `config`, which it is then
    /// assumed to have.
    pub fn due(&mut self, account: &AccountId, config: &WorkerConfig) -> bool {
        if self.sent.get(account) == Some(config) {
            return false;
        }
        self.sent.insert(account.clone(), config.clone());
        true
    }

    /// Forgets an account that is gone.
    pub fn forget(&mut self, account: &AccountId) {
        self.sent.remove(account);
        self.records.remove(account);
        if self
            .recording
            .as_ref()
            .is_some_and(|(owner, _, _)| owner == account)
        {
            self.recording = None;
        }
    }

    pub fn records(&self, account: &AccountId) -> Records {
        self.records.get(account).cloned().unwrap_or_default()
    }

    /// Every record of an account, replacing what was known.
    pub fn replace(&mut self, account: &AccountId, all: Vec<Record>) {
        let mut by_chat: HashMap<ChatId, Vec<Record>> = HashMap::new();
        for record in all {
            by_chat.entry(record.chat.clone()).or_default().push(record);
        }
        self.records.insert(account.clone(), Arc::new(by_chat));
    }

    /// One record, new or changed.
    pub fn update(&mut self, account: &AccountId, record: Record) {
        let records = Arc::make_mut(self.records.entry(account.clone()).or_default());
        let chat = records.entry(record.chat.clone()).or_default();
        match chat.iter_mut().find(|old| old.call_id == record.call_id) {
            Some(old) => *old = record,
            None => chat.push(record),
        }
    }

    /// The recording state of a call, or nothing once it stopped.
    pub fn set_recording(&mut self, account: &AccountId, generation: u64, state: Recording) {
        self.recording = match state {
            Recording::Stopped => match &self.recording {
                Some((_, current, _)) if *current != generation => self.recording.take(),
                _ => None,
            },
            state => Some((account.clone(), generation, state)),
        };
    }

    /// The recording of the call with this generation, if it is recorded.
    pub fn recording_of(&self, generation: u64) -> Option<(&AccountId, Recording)> {
        self.recording
            .as_ref()
            .filter(|(_, current, _)| *current == generation)
            .map(|(account, _, state)| (account, *state))
    }
}

/// The record of the call a chat's call entry shows: by its call id for an
/// entry filed here, else the one that began closest to it, the same way,
/// within the window the archive uses to tell one call from another.
pub fn record_for<'a>(records: &'a Records, message: &Message) -> Option<&'a Record> {
    let chat = records.get(&message.chat)?;
    if let Some(call_id) = message.id.strip_prefix(CALL_ENTRY_PREFIX)
        && let Some(record) = chat.iter().find(|record| record.call_id == call_id)
    {
        return Some(record);
    }
    chat.iter()
        .filter(|record| record.from_me == message.from_me)
        .map(|record| ((record.began - message.timestamp).abs(), record))
        .filter(|(distance, _)| *distance <= CALL_ENTRY_WINDOW)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, record)| record)
}

/// The first lines of a transcript, for the bands that only point to it.
pub fn preview(text: &str, limit: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= limit {
        return flat;
    }
    let mut cut: String = flat.chars().take(limit).collect();
    if let Some(space) = cut.rfind(' ') {
        cut.truncate(space);
    }
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call_transcription::State;
    use crate::model::{CallStatus, Content, Delivery};

    fn record(chat: &str, call_id: &str, began: i64, from_me: bool) -> Record {
        Record {
            chat: chat.into(),
            call_id: call_id.into(),
            began,
            from_me,
            state: State::Done,
            text: Some("Hello".into()),
            error: None,
            audio: "/calls/a.ogg".into(),
        }
    }

    fn entry(id: &str, chat: &str, timestamp: i64, from_me: bool) -> Message {
        Message {
            id: id.into(),
            chat: chat.into(),
            sender: chat.into(),
            sender_name: None,
            from_me,
            timestamp,
            history_order: None,
            content: Content::Call {
                video: false,
                status: CallStatus::Answered,
                duration: 60,
                group: false,
                participants: None,
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    #[test]
    fn a_transcript_follows_its_call_whoever_filed_the_entry() {
        let account = AccountId("1".into());
        let mut state = WindowState::default();
        state.replace(
            &account,
            vec![
                record("ana", "CALL1", 1_000, true),
                record("ana", "CALL2", 5_000, false),
            ],
        );
        let records = state.records(&account);
        // Our own entry names the call.
        let own = entry(&format!("{CALL_ENTRY_PREFIX}CALL2"), "ana", 4_000, false);
        assert_eq!(record_for(&records, &own).unwrap().call_id, "CALL2");
        // The phone's call-log message does not: the time and the side do.
        let phone = entry("3EB0PHONE", "ana", 1_030, true);
        assert_eq!(record_for(&records, &phone).unwrap().call_id, "CALL1");
        let wrong_side = entry("3EB0PHONE", "ana", 1_030, false);
        assert!(record_for(&records, &wrong_side).is_none());
        let too_far = entry("3EB0PHONE", "ana", 1_000 + CALL_ENTRY_WINDOW + 1, true);
        assert!(record_for(&records, &too_far).is_none());
        assert!(record_for(&records, &entry("x", "bob", 1_000, true)).is_none());
    }

    #[test]
    fn records_are_kept_per_account_and_updated_in_place() {
        let one = AccountId("1".into());
        let two = AccountId("2".into());
        let mut state = WindowState::default();
        state.update(&one, record("ana", "CALL1", 1, true));
        let mut changed = record("ana", "CALL1", 1, true);
        changed.state = State::Failed;
        state.update(&one, changed);
        assert_eq!(state.records(&one)["ana"].len(), 1);
        assert_eq!(state.records(&one)["ana"][0].state, State::Failed);
        assert!(state.records(&two).is_empty());
        state.forget(&one);
        assert!(state.records(&one).is_empty());
    }

    #[test]
    fn the_banner_follows_the_recorded_call_only() {
        let account = AccountId("1".into());
        let mut state = WindowState::default();
        state.set_recording(&account, 7, Recording::Running);
        assert_eq!(state.recording_of(7), Some((&account, Recording::Running)));
        assert_eq!(state.recording_of(8), None);
        state.set_recording(&account, 7, Recording::Paused);
        assert_eq!(state.recording_of(7), Some((&account, Recording::Paused)));
        // An older call stopping leaves the current one alone.
        state.set_recording(&account, 9, Recording::Running);
        state.set_recording(&account, 7, Recording::Stopped);
        assert_eq!(state.recording_of(9), Some((&account, Recording::Running)));
        state.set_recording(&account, 9, Recording::Stopped);
        assert!(state.recording.is_none());
    }

    #[test]
    fn a_worker_is_told_a_setting_once() {
        let account = AccountId("1".into());
        let config = crate::call_transcription::Config::default().for_account(&account);
        let mut state = WindowState::default();
        assert!(state.due(&account, &config));
        assert!(!state.due(&account, &config));
        let mut on = config.clone();
        on.enabled = true;
        assert!(state.due(&account, &on));
    }

    #[test]
    fn a_preview_cuts_at_a_word() {
        assert_eq!(preview("short  text\nhere", 50), "short text here");
        assert_eq!(preview("one two three four", 10), "one two…");
    }
}
