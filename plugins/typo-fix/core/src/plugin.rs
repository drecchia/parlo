//! What each delivery does. The calls are the host's ([`Host`]), and the
//! instance may end at any of them: what must last is in records.

use std::hash::{DefaultHasher, Hasher};

use parlo_plugin_types::{
    ChatRef, Content, Error, Event, Hook, Keep, Label, MessageStored, Needed, Node, Op, Owner,
    Query, Record, RecordRef, Resolve, SendKind, SetSetting, SetTree, SettingRef, Star, TicketRef,
    Tree, UiAction, UiKey, Verdict, code, draft,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::checks::Checks;
use crate::fix::{self, Fix};
use crate::mask::Masked;
use crate::words::Dictionary;
use crate::{Host, MAX_CHARS, ask, view};

const PROVIDER: &str = "provider";
const MODEL: &str = "model";
const AUTOMATIC: &str = "automatic";
const DICTIONARY: &str = "dictionary";

const FIX: &str = "fix";
const WAITING: &str = "waiting";
const NOTES: &str = "fixed/";
/// Notes of a chat at most, for texts that never left.
const MOST_NOTES: usize = 20;

/// It goes as it is.
const AS_WRITTEN: Verdict = Verdict::Continue {
    text: None,
    mentions: None,
};

/// A fixed text that waits for the user.
#[derive(Serialize, Deserialize)]
struct Held {
    fix: Fix,
    mentions: bool,
}

/// That a text left fixed, without the text.
#[derive(Serialize, Deserialize)]
struct Note {
    before: String,
    after: String,
}

pub struct Plugin<H> {
    host: H,
    checks: Checks,
}

impl<H: Host> Plugin<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            checks: Checks::default(),
        }
    }

    pub async fn ready(&self) -> Result<(), Error> {
        let menu = SetTree {
            anchor: "chat-menu".to_owned(),
            key: UiKey::Default(Star::Star),
            tree: Some(Tree::Menu(view::chat_menu())),
            keep: Keep::Stored,
        };
        self.host.draw(menu).await
    }

    /// The text that is about to leave. An error lets it go as it is, and the
    /// host says why above the message box.
    pub async fn transform(&self, hook: Hook) -> Result<Verdict, Error> {
        let ticket = hook.at();
        let check = self.checks.enter(&ticket);
        // An edit takes no place in the order.
        let ordered = hook.kind != SendKind::Edit;
        if ordered && self.has_waiting(&hook).await? {
            return Ok(given_back());
        }
        let looked = self.look(&hook, &ticket).await;
        check.turn().await;
        let waiting = if ordered {
            self.has_waiting(&hook).await
        } else {
            Ok(false)
        };
        if waiting == Ok(true) {
            // Where the message box cannot take it, its card has to offer it.
            self.draw_ticket(&ticket, None).await;
            return Ok(given_back());
        }
        let verdict = match waiting.and(looked) {
            Ok(Some(fix)) => self.decide(&hook, &ticket, fix).await,
            Ok(None) => Ok(AS_WRITTEN),
            Err(error) => Err(error),
        };
        if !matches!(verdict, Ok(Verdict::Park { .. })) {
            self.draw_ticket(&ticket, Some(view::nothing())).await;
        }
        verdict
    }

    /// Asks the model. None when there is nothing to fix.
    async fn look(&self, hook: &Hook, ticket: &TicketRef) -> Result<Option<Fix>, Error> {
        // Before anything reads it: that takes its time in a text of any size.
        if hook.text.trim().chars().nth(MAX_CHARS).is_some() {
            return Err(unfixed(view::TOO_LONG.into()));
        }
        let dictionary = Dictionary::new(&self.text(DICTIONARY).await?);
        let masked = Masked::new(hook.text.trim());
        let (kept, any) = fix::survey(&masked, &dictionary);
        if !any {
            return Ok(None);
        }
        let provider = self.text(PROVIDER).await?;
        if provider.is_empty() {
            return Err(unfixed(view::NO_PROVIDER.into()));
        }
        let model = self.text(MODEL).await?;
        self.draw_ticket(ticket, Some(view::looking())).await;
        let request = ask::request(provider, &model, &masked, &kept);
        let answer = self.host.chat(request).await.map_err(|error| {
            // The user sent, edited or deleted it meanwhile.
            if error.code == code::CANCELLED {
                return error;
            }
            self.host.log(&format!("not fixed: {}", error.code));
            unfixed(view::why(&error))
        })?;
        let Ok(fix) = fix::read(&masked, &answer.text, &dictionary) else {
            self.host.log("not fixed: the answer changed more");
            return Err(unfixed(view::REWORDED.into()));
        };
        let changes = fix.changes().count();
        self.host.log(&format!("changes: {changes}"));
        Ok((changes > 0).then_some(fix))
    }

    /// Shows what was fixed, or lets it leave where the user chose that.
    async fn decide(&self, hook: &Hook, ticket: &TicketRef, fix: Fix) -> Result<Verdict, Error> {
        let automatic = self.setting(AUTOMATIC, Some(&hook.chat)).await? == Some(true.into());
        if automatic && fix.is_plain() {
            self.note(ticket, &fix).await?;
            return Ok(Verdict::Continue {
                text: Some(fix.text()),
                mentions: None,
            });
        }
        let held = Held {
            fix,
            mentions: !hook.mentions.is_empty(),
        };
        let mut ops = vec![put(of_ticket(ticket), json!(held))];
        if hook.kind != SendKind::Edit {
            ops.push(put(of_chat(&hook.chat, WAITING), json!(ticket.ticket)));
        }
        self.host.batch(ops).await?;
        let tree = view::fixed(&held.fix, held.mentions);
        self.draw_ticket(ticket, Some(tree)).await;
        Ok(Verdict::Park {
            reason: view::FOUND.into(),
        })
    }

    /// Whether a fixed text of this chat waits for the user.
    async fn has_waiting(&self, hook: &Hook) -> Result<bool, Error> {
        let at = of_chat(&hook.chat, WAITING);
        let Some(Value::String(waiting)) = self.host.get(at).await? else {
            return Ok(false);
        };
        Ok(waiting != hook.ticket && self.is_ours(&waiting).await?)
    }

    /// Whether the user has yet to decide about a send. It may have been
    /// edited or deleted without this plugin being told.
    async fn is_ours(&self, ticket: &str) -> Result<bool, Error> {
        match self.host.status(ticket).await {
            Ok(status) => Ok(status.holder.is_some()),
            Err(error) if error.code == code::GONE => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub async fn ui_needed(&self, needed: Needed) -> Result<(), Error> {
        if let (draft::TICKET_BAND, UiKey::Ticket(ticket)) = (needed.anchor.as_str(), needed.key) {
            let tree = if self.checks.has(&ticket) {
                view::looking()
            } else if !self.is_ours(&ticket.ticket).await? {
                view::nothing()
            } else if let Some(held) = self.held(&ticket).await? {
                view::fixed(&held.fix, held.mentions)
            } else {
                view::unlooked()
            };
            self.draw_ticket(&ticket, Some(tree)).await;
        }
        Ok(())
    }

    /// `cause` is the id of the delivery.
    pub async fn ui_action(&self, cause: &str, action: UiAction) -> Result<(), Error> {
        let UiKey::Ticket(ticket) = action.key else {
            return Err(unknown_action());
        };
        match action.action.as_str() {
            view::SEND_ORIGINAL => self.release(&ticket, None, cause).await,
            view::SEND_FIXED => match self.held(&ticket).await? {
                Some(held) => self.release(&ticket, Some(held.fix), cause).await,
                None => Ok(()),
            },
            action => {
                let at = action.strip_prefix(view::LEAVE);
                let at = at.and_then(|at| at.parse().ok());
                self.leave(&ticket, at.ok_or_else(unknown_action)?).await
            }
        }
    }

    /// The user sends it, fixed or as it was written.
    async fn release(
        &self,
        ticket: &TicketRef,
        fix: Option<Fix>,
        cause: &str,
    ) -> Result<(), Error> {
        if let Some(fix) = &fix {
            self.note(ticket, fix).await?;
        }
        let resolve = Resolve {
            ticket: ticket.ticket.clone(),
            text: fix.map(|fix| fix.text()),
            mentions: None,
            cause: cause.to_owned(),
        };
        match self.host.resolve(resolve).await {
            // A second click.
            Err(error) if error.code == code::GONE => return Ok(()),
            answer => answer?,
        }
        // Another plugin may hold it next, on the same card.
        self.draw_ticket(ticket, Some(view::nothing())).await;
        Ok(())
    }

    /// The word of a change goes to the dictionary, and back to what it was.
    async fn leave(&self, ticket: &TicketRef, at: usize) -> Result<(), Error> {
        let Some(mut held) = self.held(ticket).await? else {
            return Ok(());
        };
        // None on a second click: the tree was drawn again meanwhile.
        let Some(word) = held.fix.word(at).map(str::to_owned) else {
            return Ok(());
        };
        let written = self.text(DICTIONARY).await?;
        if !Dictionary::new(&written).has(&word) {
            let value = match written.trim().trim_end_matches(',') {
                "" => word.clone(),
                others => format!("{others}, {word}"),
            };
            self.host
                .set_setting(SetSetting {
                    key: DICTIONARY.to_owned(),
                    chat: None,
                    value: value.into(),
                    cause: None,
                })
                .await?;
        }
        held.fix.leave(&word);
        let tree = view::fixed(&held.fix, held.mentions);
        self.host
            .batch(vec![put(of_ticket(ticket), json!(held))])
            .await?;
        self.draw_ticket(ticket, Some(tree)).await;
        Ok(())
    }

    pub async fn event(&self, event: Event) -> Result<(), Error> {
        match event {
            Event::MessageStored(stored) => self.stored(stored).await,
            _ => Ok(()),
        }
    }

    /// Hangs what was written under a message this plugin fixed. One that
    /// another changed after it is that plugin's to explain.
    async fn stored(&self, stored: MessageStored) -> Result<(), Error> {
        let (Some(original), Some(text)) = (&stored.original, text_of(&stored.content)) else {
            return Ok(());
        };
        let chat = ChatRef {
            account: stored.message.account.clone(),
            chat: stored.message.chat.clone(),
        };
        let query = Query {
            account: Some(chat.account.clone()),
            owner: Some(Owner::Chat(chat)),
            prefix: NOTES.to_owned(),
            ..Query::default()
        };
        let (before, after) = (digest(original), digest(text));
        let mut notes = self.host.list(query).await?.records;
        // The one that fits best, and of those the oldest: the same text can
        // have left twice.
        let fits = notes.iter().map(|record| {
            let note: Option<Note> = serde_json::from_value(record.value.clone()).ok();
            note.map_or((false, false), |note| {
                (note.after == after, note.before == before)
            })
        });
        let best = fits.enumerate().rev().max_by_key(|(_, fits)| *fits);
        let Some((at, (sent_so, ours_alone))) =
            best.filter(|(_, (after, before))| *after || *before)
        else {
            return Ok(());
        };
        if sent_so {
            let band = SetTree {
                anchor: "message-band".to_owned(),
                key: UiKey::Message(stored.message),
                tree: Some(Tree::Band(view::written(original, ours_alone))),
                keep: Keep::Stored,
            };
            self.host.draw(band).await?;
        }
        let mut done = vec![notes.remove(at)];
        // By the order of the sends, so the oldest go.
        done.extend(notes.drain(..notes.len().saturating_sub(MOST_NOTES)));
        let done = done.into_iter().map(|record| Op::Delete(record.at));
        self.host.batch(done.collect()).await
    }

    /// Remembers that a text leaves fixed.
    async fn note(&self, ticket: &TicketRef, fix: &Fix) -> Result<(), Error> {
        let chat = ChatRef {
            account: ticket.account.clone(),
            chat: ticket.chat.clone(),
        };
        let note = Note {
            before: digest(&fix.original()),
            after: digest(&fix.text()),
        };
        let at = of_chat(&chat, &format!("{NOTES}{}", ticket.ticket));
        self.host.batch(vec![put(at, json!(note))]).await
    }

    async fn held(&self, ticket: &TicketRef) -> Result<Option<Held>, Error> {
        let held = self.host.get(of_ticket(ticket)).await?;
        // One from a later version reads as none: the original can be sent.
        Ok(held.and_then(|held| serde_json::from_value(held).ok()))
    }

    /// Without a tree, Parlo asks for one if it shows the card. The send goes
    /// on without what could not be drawn.
    async fn draw_ticket(&self, ticket: &TicketRef, tree: Option<Node>) {
        let tree = SetTree {
            anchor: draft::TICKET_BAND.to_owned(),
            key: UiKey::Ticket(ticket.clone()),
            tree: tree.map(Tree::Band),
            keep: Keep::Session,
        };
        if let Err(error) = self.host.draw(tree).await
            && !matches!(error.code.as_str(), code::GONE | code::CANCELLED)
        {
            self.host.log(&format!("a card: {}", error.code));
        }
    }

    async fn setting(&self, key: &str, chat: Option<&ChatRef>) -> Result<Option<Value>, Error> {
        self.host
            .setting(SettingRef {
                key: key.to_owned(),
                chat: chat.cloned(),
            })
            .await
    }

    /// A text of the app's settings, empty without one.
    async fn text(&self, key: &str) -> Result<String, Error> {
        Ok(match self.setting(key, None).await? {
            Some(Value::String(text)) => text,
            _ => String::new(),
        })
    }
}

fn given_back() -> Verdict {
    Verdict::Stop {
        reason: Some(view::WAITS.into()),
    }
}

fn unfixed(why: Label) -> Error {
    Error {
        detail: Some(json!({ "reason": why })),
        ..Error::new(code::FAILED, "not fixed")
    }
}

fn unknown_action() -> Error {
    Error::new(code::INVALID_PARAMS, "no such action")
}

fn text_of(content: &Content) -> Option<&str> {
    match content {
        Content::Text { text } => Some(text),
        Content::Image { caption, .. }
        | Content::Video { caption, .. }
        | Content::Document { caption, .. } => caption.as_deref(),
        _ => None,
    }
}

fn digest(text: &str) -> String {
    let mut hasher = DefaultHasher::new();
    hasher.write(text.trim().as_bytes());
    format!("{:016x}", hasher.finish())
}

fn put(at: RecordRef, value: Value) -> Op {
    Op::Put(Record { at, value })
}

fn of_ticket(ticket: &TicketRef) -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::Ticket(ticket.clone()),
        key: FIX.to_owned(),
    }
}

fn of_chat(chat: &ChatRef, key: &str) -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::Chat(chat.clone()),
        key: key.to_owned(),
    }
}
