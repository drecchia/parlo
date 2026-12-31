//! What plugins add to the Forward dialog: the rows, what each one accepts, and
//! the user's confirmation on its way to the plugin. No drawing here.

pub(crate) mod dialog;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use super::outbox::{Confirmation, Seen};
use super::types::{Arg, Destination, Destinations, Error, ForwardConfirmed, Label, code};

/// How long the plugin may take to accept, all tries together.
pub const SILENCE: Duration = Duration::from_secs(10);

/// Rows one plugin may add.
const ROWS: usize = 50;

/// The longest prompt a row may ask for, in characters.
const PROMPT: u32 = 64 * 1024;

/// Checks what a plugin set, before it is kept.
pub fn check(set: &Destinations) -> Result<(), Error> {
    let bad = |why: &str| Err(Error::new(code::INVALID_PARAMS, why));
    if set.rows.len() > ROWS {
        return bad("too many rows");
    }
    let mut ids = BTreeSet::new();
    let mut accounts = BTreeSet::new();
    for row in &set.rows {
        if row.id.is_empty() || !ids.insert(&row.id) {
            return bad("each row needs an id of its own");
        }
        match &row.account {
            None if row.label.is_none() => return bad("a row without an account needs a label"),
            Some(account) if !accounts.insert(account) => {
                return bad("an account has one row at most");
            }
            _ => {}
        }
        if row
            .prompt
            .as_ref()
            .is_some_and(|prompt| !(1..=PROMPT).contains(&prompt.max))
        {
            return bad("a prompt takes between 1 and 65536 characters");
        }
    }
    Ok(())
}

/// A chip under "Send from".
#[derive(Clone, Debug, PartialEq)]
pub enum Chip<'a> {
    /// The host's own forward, picked when the dialog opens.
    OnScreen { account: &'a str },
    Plugin {
        plugin: &'a str,
        row: &'a Destination,
    },
}

/// The chips, in the accounts' order; none when there is nothing to choose.
/// `accounts` are the ones linked now, and `rows` those of each plugin that the
/// user let see the account they name.
pub fn chips<'a>(
    accounts: &'a [String],
    on_screen: &str,
    rows: &[(&'a str, &'a Destination)],
) -> Vec<Chip<'a>> {
    let mut chips = Vec::new();
    for account in accounts {
        if account == on_screen {
            chips.push(Chip::OnScreen { account });
            continue;
        }
        let of = rows
            .iter()
            .filter(|(_, row)| row.account.as_ref() == Some(account));
        chips.extend(of.map(|(plugin, row)| Chip::Plugin { plugin, row }));
    }
    if chips.iter().any(|chip| matches!(chip, Chip::Plugin { .. })) {
        chips
    } else {
        Vec::new()
    }
}

/// A message the user is about to forward.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selected<'a> {
    /// The kind of its content, as plugins read it.
    pub kind: &'a str,
    pub view_once: bool,
    /// Bytes of its file, as the sender declared them.
    pub size: Option<u64>,
}

/// Why a row does not take this selection. None when it does.
pub fn refusal(row: &Destination, account: &str, selected: &[Selected<'_>]) -> Option<Label> {
    let accepts = row.accepts.as_ref()?;
    let mut refused: Vec<&str> = Vec::new();
    for message in selected {
        let word = if message.view_once && accepts.view_once == Some(false) {
            "view-once messages"
        } else if accepts
            .kinds
            .as_ref()
            .is_some_and(|kinds| !kinds.iter().any(|kind| kind == message.kind))
        {
            words(message.kind)
        } else {
            continue;
        };
        if !refused.contains(&word) {
            refused.push(word);
        }
    }
    let bytes: u64 = selected
        .iter()
        .filter_map(|message| message.size)
        .fold(0, u64::saturating_add);
    if refused.is_empty() && accepts.max_bytes.is_some_and(|most| bytes > most) {
        refused.push("files this large");
    }
    let first = refused.first()?;
    let kinds = refused[1..].iter().fold(Label::from(*first), |list, word| {
        let more = Label::from(*word);
        Label::Key {
            key: "{list}, {more}".to_owned(),
            args: BTreeMap::from([
                ("list".to_owned(), list.into()),
                ("more".to_owned(), more.into()),
            ]),
        }
    });
    let otherwise = row
        .otherwise
        .clone()
        .unwrap_or_else(|| Label::from("Can't be sent there: {kinds}"));
    Some(filled(
        otherwise,
        &[("kinds", kinds.into()), account_arg(account)],
    ))
}

/// The line under a chip, with the account's name in it.
pub fn note(row: &Destination, account: &str) -> Option<Label> {
    Some(filled(row.note.clone()?, &[account_arg(account)]))
}

fn account_arg(account: &str) -> (&'static str, Arg) {
    ("account", Arg::from(account))
}

/// Fills in what is the host's to say. A plugin cannot say it in its place.
fn filled(label: Label, host: &[(&str, Arg)]) -> Label {
    let (key, mut args) = match label {
        Label::Text(key) => (key, BTreeMap::new()),
        Label::Key { key, args } => (key, args),
        verbatim @ Label::Verbatim { .. } => return verbatim,
    };
    for (name, value) in host {
        if key.contains(&format!("{{{name}}}")) {
            args.insert((*name).to_owned(), value.clone());
        }
    }
    if args.is_empty() {
        Label::Text(key)
    } else {
        Label::Key { key, args }
    }
}

/// The host's words for a kind of message, as source strings.
fn words(kind: &str) -> &'static str {
    match kind {
        "text" => "texts",
        "interactive" => "interactive messages",
        "image" => "photos",
        "video" => "videos",
        "audio" => "audio",
        "document" => "documents",
        "sticker" => "stickers",
        "sticker-pack" => "sticker packs",
        "location" => "locations",
        "live-location" => "live locations",
        "contact" => "contact cards",
        "poll" => "polls",
        "group-invitation" => "group invitations",
        "revoked" => "deleted messages",
        _ => "other kinds of messages",
    }
}

/// A confirmation the plugin has not accepted yet. Until it does, its id lets
/// nothing leave.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    /// What is kept once it is accepted.
    confirmation: Confirmation,
    payload: ForwardConfirmed,
    until: Duration,
    deaths: u8,
}

/// What the dialog does next.
#[derive(Clone, Debug, PartialEq)]
pub enum Next {
    /// Keep this with [`super::outbox::confirm`] in the archive the copies
    /// leave from, or of the messages for a row without an account. Once that
    /// is written, the dialog closes; until then, and if it cannot be, the id
    /// is void.
    Accepted(Box<Confirmation>),
    /// The dialog stays, with the plugin's reason or the host's words. The id
    /// is void: another click is another confirmation.
    Refused(Label),
    /// Deliver it once more, with the next `attempt`.
    Again,
}

impl Offer {
    /// The user clicked. `seen` are the messages as they are now, in the
    /// chat's order, and `cause` is the delivery's id. `now` and every other
    /// moment here are of one clock of this process.
    pub fn new(
        plugin: &str,
        cause: &str,
        payload: ForwardConfirmed,
        seen: Vec<Seen>,
        now: Duration,
    ) -> Self {
        let messages = payload.messages.iter().cloned().zip(seen).collect();
        Self {
            confirmation: Confirmation {
                plugin: plugin.to_owned(),
                cause: cause.to_owned(),
                from: payload.from.clone(),
                messages,
                to: payload.to.iter().map(|to| to.chat.chat.clone()).collect(),
            },
            payload,
            until: now + SILENCE,
            deaths: 0,
        }
    }

    pub fn payload(&self) -> &ForwardConfirmed {
        &self.payload
    }

    pub fn until(&self) -> Duration {
        self.until
    }

    /// The plugin's answer.
    pub fn answered(self, answer: Result<(), Error>, now: Duration) -> Next {
        if now >= self.until {
            return silent();
        }
        match answer {
            Ok(()) => Next::Accepted(Box::new(self.confirmation)),
            Err(error) => {
                let reason = error
                    .detail
                    .as_ref()
                    .and_then(|detail| detail.get("reason"));
                let reason = reason.and_then(|reason| serde_json::from_value(reason.clone()).ok());
                Next::Refused(reason.unwrap_or_else(|| "The plugin could not take it.".into()))
            }
        }
    }

    /// The instance ended before it answered.
    pub fn died(&mut self, now: Duration) -> Next {
        self.deaths += 1;
        if self.deaths >= 2 || now >= self.until {
            silent()
        } else {
            Next::Again
        }
    }

    /// Whether it waited too long.
    pub fn is_silent(&self, now: Duration) -> Option<Next> {
        (now >= self.until).then(silent)
    }
}

fn silent() -> Next {
    Next::Refused("The plugin did not answer. Nothing was sent.".into())
}

#[cfg(test)]
mod tests;
