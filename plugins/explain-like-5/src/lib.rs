//! Explains a message in simple words, under it, when the user asks for it in
//! the message's menu.
//!
//! This file talks to Parlo. What is asked is in [`ask`], how the answer is
//! read in [`answer`], which numbers it lost in [`numbers`], and what is drawn
//! in [`view`]: none of those calls Parlo, so `cargo test` can run them.

mod answer;
mod ask;
mod numbers;
mod view;

use std::cell::RefCell;

use parlo_plugin::types::{
    Claim, Content, CopyText, Error, Event, Found, Keep, Label, MessageRef, Node, Op, Owner, Query,
    Ready, Record, RecordRef, SetSetting, SetTree, SettingRef, SharedTranscript, Star, Tree,
    UiAction, UiKey, code,
};
use parlo_plugin::{Delivery, Level as LogLevel, Plugin, llm, log, messages, store, ui};
use serde_json::{Value, json};

use answer::Explanation;
use ask::{Level, Question};

struct Explain;
parlo_plugin::export!(Explain);

impl Plugin for Explain {
    /// Parlo keeps the menu, so it opens without asking the plugin.
    async fn ready(_: Delivery, _: Ready) -> Result<(), Error> {
        draw_menu(default_level().await?).await
    }

    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        match event {
            // The user picked another default level in Settings.
            Event::SettingsChanged(_) => draw_menu(default_level().await?).await,
            _ => Ok(()),
        }
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        let unknown = || Error::new(code::INVALID_PARAMS, "no such action");
        let UiKey::Message(message) = action.key else {
            return Err(unknown());
        };
        let mut parts = action.action.split('/');
        let verb = parts.next().unwrap_or_default();
        let level = parts.next().and_then(Level::named);
        let turn = parts.next().and_then(|turn| turn.parse().ok());
        let done = match (verb, level, turn) {
            (view::EXPLAIN, Some(level), None) => explain(&message, level, None).await,
            (view::AGAIN, Some(level), Some(_)) => explain(&message, level, turn).await,
            (view::COPY, Some(level), _) => copy(&message, level, delivery.id).await,
            (view::HIDE, ..) => draw(&message, None, Keep::Stored).await,
            (view::DISMISS, ..) => draw(&message, None, Keep::Session).await,
            _ => Err(unknown()),
        };
        match done {
            // The message was deleted or its chat locked meanwhile.
            Err(error) if matches!(error.code.as_str(), code::GONE | code::OUT_OF_SCOPE) => Ok(()),
            done => done,
        }
    }
}

/// `again` is the turn of the explanation the user wants another one of.
async fn explain(message: &MessageRef, level: Level, again: Option<u32>) -> Result<(), Error> {
    // Parlo delivers the clicks in the menu one by one, but "Try again" in the
    // band beside them.
    let Some(_running) = Running::start(message, level) else {
        return Ok(());
    };
    if default_level().await? != level {
        store::set_setting(&SetSetting {
            key: LEVEL.to_owned(),
            chat: None,
            value: level.name().into(),
            cause: None,
        })
        .await?;
        draw_menu(level).await?;
    }
    match explanation(message, level, again).await {
        Ok(found) => {
            let tree = view::explained(level, &found);
            draw(message, Some(tree), Keep::Stored).await
        }
        // For this session only: it goes when Parlo closes, and what was
        // explained before is still there under it.
        Err(why) => {
            let tree = view::failed(level, again, why);
            draw(message, Some(tree), Keep::Session).await
        }
    }
}

/// The explanation kept with the message, or a new one. An error is what the
/// user is told.
async fn explanation(
    message: &MessageRef,
    level: Level,
    again: Option<u32>,
) -> Result<Explanation, Label> {
    let text = text_of(message).await?;
    let question = Question {
        level,
        language: language().await.map_err(failed)?,
        style: setting("style").await.map_err(failed)?,
        text: &text,
    };
    let digest = question.digest();
    let kept = kept(message, level).await.map_err(failed)?;
    let turn = kept.as_ref().map_or(0, |kept| kept.turn);
    if let Some(kept) = kept.filter(|kept| still_answers(kept, &digest, again)) {
        return Ok(kept);
    }
    if text.chars().nth(ask::MAX_CHARS).is_some() {
        return Err(view::TOO_LONG.into());
    }
    let provider = setting("provider").await.map_err(failed)?;
    if provider.is_empty() {
        return Err(view::NO_PROVIDER.into());
    }
    let model = setting("model").await.map_err(failed)?;

    // A tree of the session goes away when the plugin fails or Parlo closes,
    // and a click is never delivered again: work that was cut short leaves
    // nothing behind and is not paid twice.
    draw(message, Some(view::explaining()), Keep::Session)
        .await
        .map_err(failed)?;
    let request = question.request(provider, &model);
    let completion = llm::chat(&request).await.map_err(failed)?;
    let Some(mut found) = answer::read(&completion.text, &text, digest) else {
        log(LogLevel::Info, "the answer was not understood");
        return Err(view::UNREADABLE.into());
    };

    // A band belongs to what the message says when it is set, so an old answer
    // would stand under the new text.
    if text_of(message).await? != text {
        return Err(view::CHANGED.into());
    }
    found.turn = turn.wrapping_add(1);
    let record = Record::new(record_at(message, level), json!(found));
    store::batch(vec![Op::Put(record)]).await.map_err(failed)?;
    Ok(found)
}

/// Whether the explanation that is kept is the one to show. A second click on
/// "Explain again" names the one the first click replaced, and pays nothing.
fn still_answers(kept: &Explanation, digest: &str, again: Option<u32>) -> bool {
    kept.of == digest && again != Some(kept.turn)
}

/// What the message says: its text or caption, or its transcription.
async fn text_of(message: &MessageRef) -> Result<String, Label> {
    let found = messages::read(vec![message.clone()])
        .await
        .map_err(failed)?;
    let content = match found.into_iter().next() {
        Some(Found::Message(message)) => message.content,
        Some(Found::Error(error)) => return Err(failed(error)),
        None => return Err(view::NO_TEXT.into()),
    };
    let (text, without) = match content {
        Content::Audio { .. } => (
            transcript(message).await.map_err(failed)?,
            view::NO_TRANSCRIPT,
        ),
        content => (written(content), view::NO_TEXT),
    };
    let text = text.filter(|text| !text.trim().is_empty());
    text.ok_or_else(|| without.into())
}

fn written(content: Content) -> Option<String> {
    match content {
        Content::Text { text } | Content::Interactive { text } => Some(text),
        Content::Image { caption, .. }
        | Content::Video { caption, .. }
        | Content::Document { caption, .. }
        | Content::StickerPack { caption, .. }
        | Content::GroupInvitation { caption, .. } => caption,
        _ => None,
    }
}

/// The newest transcription that other plugins share of a voice message.
async fn transcript(message: &MessageRef) -> Result<Option<String>, Error> {
    let query = Query {
        account: Some(message.account.clone()),
        owner: Some(Owner::Message(message.clone())),
        shared: Some("parlo.transcript".to_owned()),
        ..Query::default()
    };
    let shared = store::shared(&query).await?.records.into_iter();
    let newest = shared
        .filter(|shared| shared.record.state == Some(Claim::Read))
        .max_by_key(|shared| shared.at);
    Ok(newest
        .and_then(|shared| serde_json::from_value::<SharedTranscript>(shared.record.value).ok())
        .map(|transcript| transcript.text))
}

async fn copy(message: &MessageRef, level: Level, cause: String) -> Result<(), Error> {
    match kept(message, level).await? {
        Some(Explanation { text, .. }) => ui::copy(&CopyText { text, cause }).await,
        None => Err(Error::new(code::FAILED, "nothing is kept to copy")),
    }
}

fn record_at(message: &MessageRef, level: Level) -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::Message(message.clone()),
        key: format!("explained/{}", level.name()),
    }
}

/// One that another version wrote in another form counts as none.
async fn kept(message: &MessageRef, level: Level) -> Result<Option<Explanation>, Error> {
    let value: Option<Value> = store::get(&record_at(message, level)).await?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

const LEVEL: &str = "level";

async fn setting(key: &str) -> Result<String, Error> {
    let key = key.to_owned();
    let value: Option<String> = store::setting(&SettingRef { key, chat: None }).await?;
    Ok(value.unwrap_or_default().trim().to_owned())
}

/// The level used last, which is also the one picked in Settings.
async fn default_level() -> Result<Level, Error> {
    Ok(Level::named(&setting(LEVEL).await?).unwrap_or(Level::Adult))
}

async fn language() -> Result<String, Error> {
    let language = setting("language").await?;
    if language.is_empty() {
        return Ok(parlo_plugin::info().await?.locale);
    }
    Ok(language)
}

async fn draw(message: &MessageRef, tree: Option<Node>, keep: Keep) -> Result<(), Error> {
    ui::set(&SetTree {
        anchor: "message-band".to_owned(),
        key: UiKey::Message(message.clone()),
        tree: tree.map(Tree::Band),
        keep,
        at: None,
    })
    .await
}

async fn draw_menu(first: Level) -> Result<(), Error> {
    ui::set(&SetTree {
        anchor: "message-menu".to_owned(),
        key: UiKey::Default(Star::Star),
        tree: Some(Tree::Menu(view::menu(first))),
        keep: Keep::Stored,
        at: None,
    })
    .await
}

/// Only the code goes to the log.
fn failed(error: Error) -> Label {
    log(LogLevel::Info, &format!("not explained: {}", error.code));
    view::why(&error)
}

thread_local! {
    static RUNNING: RefCell<Vec<(MessageRef, Level)>> = const { RefCell::new(Vec::new()) };
}

/// Says, while it lives, that a message is being explained for this level.
struct Running(MessageRef, Level);

impl Running {
    /// None when it is already.
    fn start(message: &MessageRef, level: Level) -> Option<Self> {
        RUNNING.with_borrow_mut(|running| {
            let this = (message.clone(), level);
            if running.contains(&this) {
                return None;
            }
            running.push(this);
            Some(Self(message.clone(), level))
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.with_borrow_mut(|running| {
            running.retain(|(message, level)| (message, *level) != (&self.0, self.1));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_first_click_on_explain_again_asks_again() {
        let mut kept = answer::read("Words.", "", "a".to_owned()).unwrap();
        kept.turn = 2;
        assert!(still_answers(&kept, "a", None));
        assert!(!still_answers(&kept, "a", Some(2)));
        assert!(still_answers(&kept, "a", Some(1)));
        assert!(!still_answers(&kept, "edited", None));
    }

    #[test]
    fn the_same_question_does_not_run_twice_at_once() {
        let message = |id: &str| MessageRef {
            account: "a".to_owned(),
            chat: "c".to_owned(),
            id: id.to_owned(),
        };
        let first = Running::start(&message("1"), Level::Child);
        assert!(first.is_some());
        assert!(Running::start(&message("1"), Level::Child).is_none());
        assert!(Running::start(&message("1"), Level::Adult).is_some());
        assert!(Running::start(&message("2"), Level::Child).is_some());
        drop(first);
        assert!(Running::start(&message("1"), Level::Child).is_some());
    }
}
