//! Shows one line under a long message that says what it is about.
//!
//! A message is read, a model is asked, and the line is drawn: that is here.
//! What is decided without a call to Parlo is in `summary.rs`, and how an audio
//! waits for its transcript in `waits.rs`.

use parlo_plugin::types::{
    ChatRef, Content, Error, Event, Found, Keep, Label, Menu, MenuItem, MessageRef, Node, Op,
    Owner, Query, Ready, Record, RecordRef, ScheduleDue, SetTree, SettingRef, Star, Toast, Tone,
    Tree, UiAction, UiKey, code,
};
use parlo_plugin::{Delivery, Level, Plugin, info, llm, log, messages, store, ui};
use serde::de::DeserializeOwned;
use serde_json::json;

use busy::Busy;
use summary::{Kept, Source};

mod busy;
mod summary;
mod waits;

/// The record a summarized message has: a [`Kept`].
const SUMMARY: &str = "summary";

struct Tldr;
parlo_plugin::export!(Tldr);

impl Plugin for Tldr {
    /// Parlo keeps the menus, so they open without asking the plugin.
    async fn ready(_: Delivery, _: Ready) -> Result<(), Error> {
        let summarize = MenuItem::action(summary::SUMMARIZE.into(), "summarize");
        menu("message-menu", summarize).await?;
        let setting = "auto".to_owned();
        menu("chat-menu", MenuItem::Setting { setting }).await?;
        waits::resume().await
    }

    /// The manifest's `when` already chose the chats where it is automatic,
    /// and messages of others. History sync makes no `MessageStored`.
    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        match event {
            Event::MessageStored(stored) if stored.is_new => {
                match work(&stored.message, false).await? {
                    Outcome::NoTranscript => waits::add(&stored.message).await,
                    _ => Ok(()),
                }
            }
            // One that the plugin never summarized may be from long before it.
            Event::MessageEdited(edited)
                if Busy::is(&edited.message) || kept(&edited.message).await?.is_some() =>
            {
                work(&edited.message, false).await.map(drop)
            }
            _ => Ok(()),
        }
    }

    async fn schedule_due(_: Delivery, due: ScheduleDue) -> Result<(), Error> {
        match due.account {
            Some(account) => waits::look(&account).await,
            None => Ok(()),
        }
    }

    async fn ui_action(_: Delivery, action: UiAction) -> Result<(), Error> {
        match action.key {
            UiKey::Message(message) => work(&message, true).await.map(drop),
            _ => Ok(()),
        }
    }
}

/// What became of a message.
enum Outcome {
    Drawn,
    /// Nobody asked, and it is not one to summarize by itself.
    Nothing,
    /// An audio that nobody transcribed yet.
    NoTranscript,
    /// Somebody works on it already, and has the note.
    Joined,
    /// It says something else since the model was asked.
    Changed,
    Failed(Label),
}

/// Summarizes a message, because the user `asked` or by itself. When somebody
/// does already, they take note and go on with it.
async fn work(message: &MessageRef, asked: bool) -> Result<Outcome, Error> {
    let Some(busy) = Busy::enter(message, asked) else {
        return Ok(Outcome::Joined);
    };
    // Whether the user waits to hear of it.
    let mut tell = asked;
    let mut ask = asked;
    let mut end = Outcome::Nothing;
    loop {
        let outcome = if ask {
            asked_for(message).await?
        } else {
            automatic(message).await?
        };
        let notes = busy.take();
        tell |= notes.asked;
        let without = matches!(outcome, Outcome::Changed | Outcome::Nothing);
        // What failed before is still the reason.
        if !matches!(outcome, Outcome::Nothing) {
            end = outcome;
        }
        if !notes.again && !(notes.asked && without) {
            break;
        }
        ask = tell && without;
    }
    // The message stays as it was, and its menu can be used again.
    let why = match &end {
        Outcome::Failed(why) => why.clone(),
        Outcome::Changed => summary::CHANGED.into(),
        Outcome::NoTranscript => summary::NO_TRANSCRIPT.into(),
        _ => return Ok(end),
    };
    if tell {
        ui::toast(&Toast {
            text: why,
            tone: Tone::Warning,
            chat: None,
        })
        .await?;
    }
    Ok(end)
}

/// The user used the menu.
async fn asked_for(message: &MessageRef) -> Result<Outcome, Error> {
    let Some(content) = read(message).await? else {
        return Ok(Outcome::Nothing);
    };
    let text = match summary::source(&content) {
        Source::Text(text) => text.to_owned(),
        Source::Audio(_) => match transcript(message).await? {
            Some(text) => text,
            None => return Ok(Outcome::NoTranscript),
        },
        Source::Nothing => return Ok(Outcome::Failed(summary::NO_TEXT.into())),
    };
    summarize(message, &content, &text, true).await
}

/// A message came, was edited, or may have its transcript now.
async fn automatic(message: &MessageRef) -> Result<Outcome, Error> {
    let Some(content) = read(message).await? else {
        return Ok(Outcome::Nothing);
    };
    // Asked again, since a look comes later than the event.
    let chat = ChatRef {
        account: message.account.clone(),
        chat: message.chat.clone(),
    };
    if setting("auto", Some(chat)).await? != Some(true) {
        return Ok(Outcome::Nothing);
    }
    let text = match summary::source(&content) {
        Source::Text(text) if is_over(text.chars().count(), "min-characters", 600).await? => {
            text.to_owned()
        }
        Source::Audio(seconds) if is_over(seconds as usize, "min-seconds", 60).await? => {
            match transcript(message).await? {
                Some(text) => text,
                None => return Ok(Outcome::NoTranscript),
            }
        }
        _ => return Ok(Outcome::Nothing),
    };
    summarize(message, &content, &text, false).await
}

/// Draws the summary of `text`, which `content` says or is heard to say. The
/// model is asked once for each text, and again only when the user asks.
async fn summarize(
    message: &MessageRef,
    content: &Content,
    text: &str,
    asked: bool,
) -> Result<Outcome, Error> {
    let of = summary::fingerprint(text);
    if let Some(kept) = kept(message).await?.filter(|kept| kept.of == of) {
        match kept.line {
            Some(line) => return show(message, content, text, &line).await,
            // It failed, or Parlo closed meanwhile: it may have been paid for.
            None if !asked => return Ok(Outcome::Nothing),
            None => {}
        }
    }
    let provider: Option<String> = setting("provider", None).await?;
    let Some(provider) = provider.filter(|provider| !provider.is_empty()) else {
        return Ok(Outcome::Failed(summary::NO_PROVIDER.into()));
    };
    let model: Option<String> = setting("model", None).await?;
    let language: Option<String> = setting("language", None).await?;
    let language = match language.filter(|language| !language.trim().is_empty()) {
        Some(language) => language,
        None => info().await?.locale,
    };
    let request = summary::request(provider, &model.unwrap_or_default(), &language, text);

    // Before the request, so that an instance that ends does not pay twice.
    keep(message, &of, None).await?;
    draw(message, Some(summary::progress()), Keep::Session).await?;
    let done = match llm::chat(&request).await {
        Ok(answer) => match summary::one_line(&answer.text) {
            Some(line) => finish(message, content, text, &of, &line).await,
            None => Ok(Outcome::Failed(summary::NO_ANSWER.into())),
        },
        Err(error) => {
            log(Level::Warn, &format!("no summary: {}", error.code));
            Ok(Outcome::Failed(summary::why(&error)))
        }
    };
    // Only the progress line: a stored band stays. The message may be gone.
    let _ = draw(message, None, Keep::Session).await;
    done
}

async fn finish(
    message: &MessageRef,
    content: &Content,
    text: &str,
    of: &str,
    line: &str,
) -> Result<Outcome, Error> {
    if says_still(message, content).await? {
        keep(message, of, Some(line)).await?;
        if let Outcome::Drawn = show(message, content, text, line).await? {
            return Ok(Outcome::Drawn);
        }
    }
    // Of an edited one it is remembered that it had a summary. Of one that was
    // deleted meanwhile nothing is.
    match read(message).await? {
        Some(now) if summary::source(&now) != Source::Nothing => keep(message, of, None).await?,
        _ => store::batch(vec![Op::Delete(record(message))]).await?,
    }
    Ok(Outcome::Changed)
}

/// A band belongs to what the message says when it is drawn, so one that was
/// edited in that moment would have the line of its old text.
async fn show(
    message: &MessageRef,
    content: &Content,
    text: &str,
    line: &str,
) -> Result<Outcome, Error> {
    draw(message, Some(summary::band(line, text)), Keep::Stored).await?;
    if says_still(message, content).await? {
        return Ok(Outcome::Drawn);
    }
    draw(message, None, Keep::Stored).await?;
    Ok(Outcome::Changed)
}

async fn says_still(message: &MessageRef, content: &Content) -> Result<bool, Error> {
    let now = read(message).await?;
    Ok(now.is_some_and(|now| summary::source(&now) == summary::source(content)))
}

/// What other plugins heard in an audio.
async fn transcript(message: &MessageRef) -> Result<Option<String>, Error> {
    let page = store::shared(&Query {
        account: Some(message.account.clone()),
        owner: Some(Owner::Message(message.clone())),
        shared: Some("parlo.transcript".to_owned()),
        ..Query::default()
    })
    .await?;
    Ok(summary::newest(page.records))
}

/// None when the message is gone, or not the plugin's to see any more.
async fn read(message: &MessageRef) -> Result<Option<Content>, Error> {
    let found = messages::read(vec![message.clone()]).await?;
    match found.into_iter().next() {
        Some(Found::Message(message)) => Ok(Some(message.content)),
        Some(Found::Error(error)) if !matches!(&*error.code, code::GONE | code::OUT_OF_SCOPE) => {
            Err(error)
        }
        _ => Ok(None),
    }
}

async fn setting<T: DeserializeOwned>(
    key: &str,
    chat: Option<ChatRef>,
) -> Result<Option<T>, Error> {
    let key = key.to_owned();
    store::setting(&SettingRef { key, chat }).await
}

async fn is_over(length: usize, key: &str, default: usize) -> Result<bool, Error> {
    Ok(length > setting(key, None).await?.unwrap_or(default))
}

async fn kept(message: &MessageRef) -> Result<Option<Kept>, Error> {
    store::get(&record(message)).await
}

fn record(message: &MessageRef) -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::Message(message.clone()),
        key: SUMMARY.to_owned(),
    }
}

async fn keep(message: &MessageRef, of: &str, line: Option<&str>) -> Result<(), Error> {
    let value = json!({ "of": of, "line": line });
    store::batch(vec![Op::Put(Record::new(record(message), value))]).await
}

async fn draw(message: &MessageRef, band: Option<Node>, keep: Keep) -> Result<(), Error> {
    ui::set(&SetTree {
        anchor: "message-band".to_owned(),
        key: UiKey::Message(message.clone()),
        tree: band.map(Tree::Band),
        keep,
        at: None,
    })
    .await
}

async fn menu(anchor: &str, item: MenuItem) -> Result<(), Error> {
    ui::set(&SetTree {
        anchor: anchor.to_owned(),
        key: UiKey::Default(Star::Star),
        tree: Some(Tree::Menu(Menu { items: vec![item] })),
        keep: Keep::Stored,
        at: None,
    })
    .await
}
