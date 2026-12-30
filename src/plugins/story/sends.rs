//! What a story says of the sends of plugins: the Forward dialog, WhatsApp's
//! answers, and what left.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use super::super::content;
use super::super::forward::dialog::{self, Choice};
use super::super::host::forwards::Forwarding;
use super::super::host::gate::sends::refusal;
use super::super::host::gate::{Op, made, pace};
use super::super::outbox::{
    Caps, End, Failure, MadeBy, Outcome, Release, ReleasedPart, State, Ticket,
};
use super::super::pacing::{self, Settings};
use super::super::types::{
    self, Account, AccountState, BlockedBy, ChatRef, ForwardConfirmed, ForwardTo, Pace,
    PartContent, SendStatus, code,
};
use super::{PATIENCE, Story, home};
use crate::backend::Refusal;
use crate::i18n::Locale;
use crate::model::{self, Message};

/// How WhatsApp takes a part that is sent.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Answered {
    pub state: Took,
    /// For `failed`.
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub retryable: bool,
    /// It was refused for the rate.
    #[serde(default)]
    pub rate: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Took {
    Sent,
    Failed,
    Unknown,
}

/// The user confirms the Forward dialog with a row of the plugin's.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Forward {
    pub from: String,
    pub messages: Vec<String>,
    pub row: String,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub prompt: Option<String>,
}

/// The rows of the plugin's in that dialog.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Rows {
    pub from: String,
    pub messages: Vec<String>,
    /// Their labels, or the names of their accounts.
    pub items: Vec<String>,
    /// Why each does not take these messages, by its id.
    #[serde(default)]
    pub refused: BTreeMap<String, String>,
}

/// A message a plugin sent. What is left out is not looked at.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Out {
    pub chat: Option<String>,
    pub account: Option<String>,
    pub kind: Option<String>,
    pub text: Option<String>,
    pub reply_to: Option<String>,
    /// What is in its file.
    pub blob: Option<String>,
    pub state: Option<Took>,
}

/// How many sends of the plugin's there are.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tickets {
    pub waiting: Option<usize>,
    pub parked: Option<usize>,
    pub ended: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Paces {
    /// WhatsApp refuses for the rate.
    Refused,
    /// The user starts the line again.
    Resume,
    /// The user stops the sends of plugins, and lets them go on.
    Pause,
    Unpause,
}

/// Why the first waiting send of a chat waits.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Paced {
    pub chat: String,
    #[serde(default)]
    pub blocked_by: Option<BlockedBy>,
}

/// An account changes its state; `removed` unlinks it, and one that is not
/// there is linked.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountIs {
    pub id: String,
    pub state: String,
}

/// What became of a message a plugin sent.
#[derive(Clone, Debug)]
pub(super) struct Left {
    id: String,
    chat: String,
    account: String,
    kind: String,
    text: String,
    reply_to: Option<String>,
    blob: Option<String>,
    state: Option<Took>,
}

impl Out {
    fn is(&self, left: &Left) -> bool {
        let same =
            |known: &Option<String>, found: &str| known.as_ref().is_none_or(|known| known == found);
        same(&self.chat, &left.chat)
            && same(&self.account, &left.account)
            && same(&self.kind, &left.kind)
            && same(&self.text, &left.text)
            && (self.reply_to.is_none() || self.reply_to == left.reply_to)
            && (self.blob.is_none() || self.blob == left.blob)
            && (self.state.is_none() || self.state == left.state)
    }
}

pub(super) fn state(name: &str) -> Result<AccountState, String> {
    let state = serde_json::from_value(json!(name)).unwrap_or(AccountState::Unsupported);
    if state == AccountState::Unsupported {
        return Err(format!("{name:?} is no state of an account"));
    }
    Ok(state)
}

/// What a story writes for a kind without a file.
pub(super) fn plain(kind: &str, fields: &Value) -> Result<model::Content, String> {
    let mut content = fields.clone();
    content["kind"] = json!(kind);
    let told: types::Content =
        serde_json::from_value(content).map_err(|error| error.to_string())?;
    match told {
        types::Content::Poll { question, options } => Ok(model::Content::Poll {
            question,
            options,
            state: Default::default(),
        }),
        types::Content::Location {
            latitude,
            longitude,
            name,
            address,
        } => Ok(model::Content::Location {
            latitude,
            longitude,
            name,
            address,
        }),
        types::Content::Contact { name, vcard } => Ok(model::Content::Contact {
            display_name: name,
            vcard,
        }),
        _ => Err("a story cannot make this kind yet".to_owned()),
    }
}

impl Story {
    fn name_of_chat(&self, id: &str) -> String {
        let mut chats = self.chats.iter();
        let known = chats.find(|(_, (account, chat))| *account == self.home.id && chat == id);
        known.map_or_else(|| id.to_owned(), |(name, _)| name.clone())
    }

    /// As the dialog shows it.
    fn title(&self, name: &str) -> String {
        let (account, id) = &self.chats[name];
        let mut homes = std::iter::once(&self.home).chain(&self.others);
        let home = homes.find(|home| home.id == *account);
        let chat = home.and_then(|home| home.archive.chat(id).ok().flatten());
        chat.map_or_else(|| name.to_owned(), |chat| chat.name)
    }

    fn choices(&self, from: &str, messages: &[String]) -> Result<Vec<Choice>, String> {
        let account = &self.chats.get(from).ok_or("there is no such chat")?.0;
        let found: Vec<Message> = messages
            .iter()
            .map(|name| self.message(name).map(|(_, message)| message))
            .collect::<Result<_, _>>()?;
        let selected: Vec<_> = found.iter().map(dialog::selected).collect();
        Ok(dialog::choices(
            &self.desk,
            Locale::English,
            account,
            &selected,
        ))
    }

    pub(super) fn rows(&mut self, rows: &Rows) -> Result<(), String> {
        if rows.items.is_empty() {
            self.rest(PATIENCE)?;
        }
        let mut found = (Vec::new(), BTreeMap::new());
        self.until(PATIENCE, "", |story| {
            let choices = story.choices(&rows.from, &rows.messages)?;
            found = (
                choices.iter().map(|choice| choice.name.clone()).collect(),
                choices
                    .into_iter()
                    .filter_map(|choice| Some((choice.row.id, choice.refused?)))
                    .collect(),
            );
            Ok(found.0 == rows.items && found.1 == rows.refused)
        })
        .map_err(|why| format!("found {:?}, refused {:?} {why}", found.0, found.1))
    }

    pub(super) fn forward(&mut self, asked: &Forward) -> Result<(), String> {
        let mut choice = None;
        self.until(PATIENCE, "", |story| {
            let choices = story.choices(&asked.from, &asked.messages)?;
            choice = choices
                .into_iter()
                .find(|choice| choice.row.id == asked.row);
            Ok(choice.is_some())
        })
        .map_err(|why| format!("there is no row {:?} {why}", asked.row))?;
        let choice = choice.ok_or("there is no such row")?;
        self.dialog = None;
        if let Some(why) = choice.refused {
            self.dialog = Some(why);
            return Ok(());
        }
        let place = |name: &String| {
            let (account, chat) = self.chats.get(name)?.clone();
            Some(ChatRef { account, chat })
        };
        let from = place(&asked.from).ok_or("there is no such chat")?;
        let to: Option<Vec<_>> = asked
            .to
            .iter()
            .map(|name| {
                Some(ForwardTo {
                    chat: place(name)?,
                    title: self.title(name),
                })
            })
            .collect();
        let forward = ForwardConfirmed {
            row: asked.row.clone(),
            from,
            messages: asked.messages.clone(),
            to: to.ok_or("there is no such chat")?,
            prompt: asked.prompt.clone(),
        };
        self.shared.confirm_forward(&choice.plugin, forward);
        // Longer than the plugin may take.
        self.until(PATIENCE * 2, "the dialog still waits", |story| {
            story.dialog = match story.shared.forwarding() {
                Some((Forwarding::Waiting, _)) => return Ok(false),
                Some((Forwarding::Taken, _)) => Some("closed".to_owned()),
                Some((Forwarding::Refused(why), _)) => {
                    let desk = &story.desk;
                    Some(dialog::words(desk, Locale::English, &choice.plugin, &why))
                }
                // Parlo closed meanwhile.
                None => None,
            };
            Ok(true)
        })
    }

    pub(super) fn outgoing(&mut self, expected: &[Out]) -> Result<(), String> {
        let holds = |story: &Self| {
            story.outgoing.len() == expected.len()
                && expected
                    .iter()
                    .zip(&story.outgoing)
                    .all(|(out, left)| out.is(left))
        };
        let settled = self.until(PATIENCE, "", |story| Ok(holds(story)));
        if settled.is_ok() {
            // Nothing more is on its way.
            self.rest(PATIENCE)?;
        }
        if holds(self) {
            return Ok(());
        }
        // Why the rest did not leave: a pace is easily taken for a failure.
        let tickets = self.home.gate.tickets().to_vec();
        let mut waiting = String::new();
        for ticket in tickets.iter().filter(|ticket| ticket.sender.is_some()) {
            let pace = self.pace_of(ticket)?;
            waiting += &format!("\n    {} waits: {pace:?}", ticket.chat);
        }
        Err(format!("found {:#?}{waiting}", self.outgoing))
    }

    /// What holds a send of a plugin's.
    fn pace_of(&mut self, ticket: &Ticket) -> Result<Option<Pace>, String> {
        let Some(sender) = &ticket.sender else {
            return Ok(None);
        };
        let asked = SendStatus::of_ticket(&self.home.id, &ticket.id);
        let may = self.may_send();
        let status = self.home.gate.with_outbox(
            &self.home.archive,
            &self.home.commands,
            &may,
            |outbox, db, out, now| outbox.status_of(db, out, &sender.plugin, &asked, now),
        );
        status
            .map(|status| status.pace)
            .map_err(|error| error.to_string())
    }

    pub(super) fn count_tickets(&mut self, expected: &Tickets) -> Result<(), String> {
        let mut found = (0, 0, 0);
        self.until(PATIENCE, "", |story| {
            found = (0, 0, 0);
            story.each(|story| {
                for ticket in story.home.gate.tickets() {
                    match (&ticket.sender, ticket.state) {
                        (None, _) => {}
                        (Some(_), State::Parked) => found.1 += 1,
                        (Some(_), _) => found.0 += 1,
                    }
                }
                let ended = "SELECT count(*) FROM plugin_ticket_ends";
                let connection = story.home.archive.plugin_data();
                let ended = connection.query_row(ended, [], |row| row.get::<_, i64>(0));
                // Nothing was sent from here yet.
                found.2 += usize::try_from(ended.unwrap_or(0)).unwrap_or(0);
                Ok(())
            })?;
            let same = |known: Option<usize>, found| known.is_none_or(|known| known == found);
            Ok(same(expected.waiting, found.0)
                && same(expected.parked, found.1)
                && same(expected.ended, found.2))
        })
        .map_err(|_| {
            let (waiting, parked, ended) = found;
            format!("found {waiting} waiting, {parked} parked and {ended} ended")
        })
    }

    pub(super) fn account(&mut self, is: &AccountIs) -> Result<(), String> {
        let mut accounts = self.shared.known_accounts();
        if is.state == "removed" {
            accounts.retain(|account| account.account != is.id);
            self.shared.set_accounts(accounts);
            self.shared.account_gone(&is.id);
            if self.home.id == is.id {
                let next = self
                    .others
                    .first()
                    .ok_or("it is the only account")?
                    .id
                    .clone();
                self.go_home(&next);
            }
            self.others.retain(|home| home.id != is.id);
            return Ok(());
        }
        let state = state(&is.state)?;
        match accounts.iter_mut().find(|account| account.account == is.id) {
            Some(account) => account.state = state,
            None => accounts.push(Account {
                account: is.id.clone(),
                id: Some(format!("1555000{:04}@s.whatsapp.net", accounts.len())),
                name: is.id.clone(),
                default: false,
                open: false,
                state,
                reason: None,
            }),
        }
        self.shared.set_accounts(accounts);
        Ok(())
    }

    pub(super) fn paces(&mut self, paces: Paces) -> Result<(), String> {
        self.each(|story| {
            let connection = story.home.archive.plugin_data();
            let what = match paces {
                Paces::Refused => {
                    let failed = |error: rusqlite::Error| error.to_string();
                    let transaction = connection.unchecked_transaction().map_err(failed)?;
                    story.home.gate.refuse_rate(connection).map_err(failed)?;
                    transaction.commit().map_err(failed)?;
                    return Ok(());
                }
                Paces::Resume => pace::What::StartAgain,
                Paces::Pause | Paces::Unpause => {
                    let paused = paces == Paces::Pause;
                    return story.save_pace(|_, caps| caps.paused = paused);
                }
            };
            story.handle(Op::Pace(pace::Op {
                what,
                reply: Box::new(|_| {}),
            }));
            Ok(())
        })
    }

    /// No account of the story takes the breaks and the sleep its pace would
    /// draw at random. All else of the pace holds.
    pub(super) fn takes_no_breaks(&mut self) -> Result<(), String> {
        self.each(|story| story.save_pace(|settings, _| settings.pace.rest = false))
    }

    fn save_pace(&mut self, change: impl FnOnce(&mut Settings, &mut Caps)) -> Result<(), String> {
        let connection = self.home.archive.plugin_data();
        let failed = |error: rusqlite::Error| error.to_string();
        let mut settings = pacing::settings(connection).map_err(failed)?;
        let mut caps = pacing::caps(connection).map_err(failed)?;
        change(&mut settings, &mut caps);
        self.handle(Op::Pace(pace::Op {
            what: pace::What::Save {
                settings: Box::new(settings),
                caps,
                confirmed: Vec::new(),
            },
            reply: Box::new(|_| {}),
        }));
        Ok(())
    }

    pub(super) fn paced(&mut self, expected: &Paced) -> Result<(), String> {
        let chat = self.chat_id(Some(&expected.chat));
        let mut found = "no send waits there".to_owned();
        self.until(PATIENCE, "", |story| {
            let mut tickets = story.home.gate.tickets().iter();
            let ticket = tickets.find(|ticket| ticket.chat == chat && ticket.sender.is_some());
            let Some(ticket) = ticket.cloned() else {
                return Ok(expected.blocked_by.is_none());
            };
            let blocked = story.pace_of(&ticket)?.and_then(|pace| pace.blocked_by);
            found = format!("{blocked:?}");
            Ok(blocked == expected.blocked_by)
        })
        .map_err(|_| format!("found {found}"))
    }

    /// Whether upstream would let a send go to its chat.
    pub(super) fn may_send(
        &self,
    ) -> impl Fn(&super::super::outbox::Ticket) -> Result<(), Failure> + use<> {
        let refuses: Vec<_> = self
            .refuses
            .iter()
            .filter(|(account, ..)| *account == self.home.id)
            .cloned()
            .collect();
        move |ticket| {
            let refused = refuses.iter().find(|(_, chat, _)| *chat == ticket.chat);
            refused.map_or(Ok(()), |(.., blocked)| {
                Err(if *blocked {
                    refusal(Refusal::Blocked)
                } else {
                    Failure::new(code::READ_ONLY, super::super::host::gate::sends::READ_ONLY)
                })
            })
        }
    }

    /// Every number is on WhatsApp but those the script says are not.
    pub(super) fn look_up(&mut self) {
        for (ticket, chat) in self.home.gate.take_lookups() {
            let number = chat.split_once('@').map_or(chat.as_str(), |(user, _)| user);
            let answer = Ok((!self.nobody.contains(number)).then_some(chat));
            self.handle(Op::Made(Box::new(made::Op::LookedUp { ticket, answer })));
        }
    }

    /// Sends one part of a plugin's send, and hears WhatsApp's answer.
    pub(super) fn send_made(&mut self, release: Release, by: MadeBy) -> Result<(), String> {
        for (number, part) in release.parts {
            let ReleasedPart::Made(part) = part else {
                continue;
            };
            let id = by
                .message
                .clone()
                .unwrap_or_else(|| format!("out-{}", self.outgoing.len()));
            self.clock += 60;
            let (kind, content, blob) = self.made_content(&id, &part.what)?;
            let message = json!({
                "id": id, "chat": release.chat, "sender": "me@s.whatsapp.net",
                "sender_name": null, "from_me": true, "timestamp": self.clock,
                "content": content, "status": "sent", "quoted": null, "reactions": [],
                "edited": false,
            });
            let message: Message = serde_json::from_value(message)
                .map_err(|error| format!("cannot make what a plugin sent: {error}"))?;
            self.home.gate.hand(&release.ticket, number);
            let kept = self.home.gate.row_due(&self.home.archive, &message)
                && self.home.archive.insert_message(&message, None).is_ok();
            if kept {
                self.home
                    .gate
                    .stored(&self.home.archive, &message, true, false);
            }
            self.home.gate.handed();
            let took = self.answers.pop_front();
            let name = self.name_of_chat(&release.chat);
            if by.message.is_some() {
                self.outgoing.retain(|left| left.id != id);
            }
            self.outgoing.push(Left {
                id: id.clone(),
                chat: name.clone(),
                account: self.home.id.clone(),
                kind: kind.to_owned(),
                text: content::text(&message.content)
                    .unwrap_or_default()
                    .to_owned(),
                reply_to: release.quote.as_ref().map(|quote| quote.id.clone()),
                blob,
                state: Some(took.as_ref().map_or(Took::Sent, |took| took.state)),
            });
            let account = self.home.id.clone();
            self.messages
                .insert(id.clone(), (account, release.chat.clone(), id.clone()));
            if took.as_ref().is_some_and(|took| took.state == Took::Failed) {
                let (archive, failed) = (&self.home.archive, model::Delivery::Failed);
                let noted = archive.set_status(&release.chat, &id, failed, self.clock);
                noted.map_err(|error| format!("cannot mark what failed: {error}"))?;
            }
            let outcome = outcome(took);
            let may = self.may_send();
            self.home.gate.with_outbox(
                &self.home.archive,
                &self.home.commands,
                &may,
                |outbox, db, out, now| {
                    outbox.ended(db, out, &release.ticket, number, End::Done, now);
                    outbox.settled(db, out, &id, outcome, now);
                },
            );
            self.say_chats()?;
        }
        Ok(())
    }

    fn made_content(
        &self,
        id: &str,
        what: &PartContent,
    ) -> Result<(&'static str, model::Content, Option<String>), String> {
        let mut told = serde_json::to_value(what).map_err(|error| error.to_string())?;
        let kind = match what {
            PartContent::Text { text } => {
                return Ok(("text", model::Content::text(text.clone()), None));
            }
            PartContent::Location { .. } => {
                return Ok(("location", plain("location", &told)?, None));
            }
            PartContent::Image { .. } => "image",
            PartContent::Video { .. } => "video",
            PartContent::Audio { .. } => "audio",
            PartContent::Document { .. } => "document",
        };
        let blob = told["blob"].as_str().unwrap_or_default().to_owned();
        let file = self
            .home
            .gate
            .outgoing_file(&blob)
            .ok_or("its file is gone")?;
        let path = home(Path::new(&self.folder), &self.home.id)
            .join("media")
            .join(format!("{id}.bin"));
        std::fs::copy(&file, &path).map_err(|error| format!("cannot copy a file: {error}"))?;
        let holds = std::fs::read_to_string(&path).ok();
        if let Some(told) = told.as_object_mut() {
            told.remove("blob");
        }
        let caption = told["caption"].as_str().map(str::to_owned);
        let content: types::Content =
            serde_json::from_value(told).map_err(|error| error.to_string())?;
        let mut content = content::drawn(&content, Some(path)).ok_or("it has no file")?;
        if let model::Content::Image { caption: here, .. }
        | model::Content::Video { caption: here, .. }
        | model::Content::Document { caption: here, .. } = &mut content
        {
            *here = caption;
        }
        Ok((kind, content, holds))
    }
}

fn outcome(took: Option<Answered>) -> Outcome {
    match took {
        None => Outcome::Sent,
        Some(Answered {
            state: Took::Sent, ..
        }) => Outcome::Sent,
        Some(Answered {
            state: Took::Unknown,
            ..
        }) => Outcome::Unknown,
        Some(Answered {
            code,
            retryable,
            rate,
            ..
        }) => {
            let code = match (&code, rate) {
                (_, true) => code::RATE_LIMITED,
                (Some(code), _) => code,
                (None, _) => code::FAILED,
            };
            let mut why = Failure::new(code, "It could not be sent.");
            why.retryable |= retryable;
            Outcome::Failed(why)
        }
    }
}
