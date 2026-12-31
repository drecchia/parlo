//! The band under a message, from the wish to the translation.

use std::collections::HashMap;
use std::rc::Rc;

use parlo_plugin_types::{
    ChatRef, Error, Found, Keep, MessageRef, MessageStored, Messages, Node, Op, Owner,
    ReadMessages, UiKey, code,
};
use serde::{Deserialize, Serialize};

use super::{Core, PAGE, at, band, chat_of, put};
use crate::host::HostCall;
use crate::ui::MESSAGE_BAND;
use crate::window::{Band, Status};
use crate::{Answer, Job, Mode, Stored, digest, known, same_language, seed, translatable, ui};

pub(super) const BAND: &str = "band";

/// Which translation a message's stored band shows.
#[derive(Serialize, Deserialize)]
pub(super) struct Shown {
    pub target: String,
    /// Chosen in the message's menu: it stays when our language changes.
    #[serde(default)]
    pub asked: bool,
}

impl Core {
    /// A message on screen of a chat that translates has no band.
    pub(super) async fn band_needed(self: Rc<Self>, message: MessageRef) -> Result<(), Error> {
        let Some(text) = self.text_of(&message).await? else {
            return self.draw(&message, None, Keep::Stored).await;
        };
        let Some(languages) = self.languages(&chat_of(&message)).await? else {
            // Asked for again once a setting changes.
            return self.draw(&message, None, Keep::Stored).await;
        };
        self.translate(message, text, languages.mine, Mode::Auto)
            .await
    }

    /// The user wants a message in `target`; `asked` in its menu, and not by
    /// "Try again" under an automatic one.
    pub(super) async fn band_asked(
        self: Rc<Self>,
        message: MessageRef,
        target: String,
        asked: bool,
    ) -> Result<(), Error> {
        if target.is_empty() {
            return Ok(());
        }
        let Some(text) = self.text_of(&message).await? else {
            return Ok(());
        };
        if asked {
            let (core, target) = (Rc::clone(&self), target.clone());
            Rc::clone(&self).spawn(async move { core.remember(&target).await });
        }
        let mode = if asked { Mode::Asked } else { Mode::Auto };
        self.translate(message, text, target, mode).await
    }

    /// Hides a message's band until Parlo closes.
    pub(super) async fn hide(&self, message: &MessageRef) -> Result<(), Error> {
        self.bands.borrow_mut().hide(message);
        self.draw(message, Some(ui::nothing()), Keep::Session).await
    }

    /// A message we sent, or an edit: when it went out translated, its band
    /// shows what we wrote.
    pub(super) async fn sent(&self, stored: MessageStored) -> Result<(), Error> {
        let (Some(original), Some(text)) = (&stored.original, translatable(&stored.content)) else {
            return Ok(());
        };
        let Some(languages) = self.languages(&chat_of(&stored.message)).await? else {
            return Ok(());
        };
        let Some(wrote) = seed(original, text, &languages.mine) else {
            return Ok(());
        };
        let shown = Shown {
            target: wrote.target.clone(),
            asked: false,
        };
        let of = || Owner::Message(stored.message.clone());
        self.batch(vec![
            put(of(), &Stored::key(&wrote.target), &wrote),
            put(of(), BAND, &shown),
        ])
        .await?;
        self.draw_stored(&stored.message, wrote).await
    }

    /// Draws what is known of a translation, or asks for it. Returns once the
    /// band says it is under way.
    async fn translate(
        self: Rc<Self>,
        message: MessageRef,
        text: String,
        target: String,
        mode: Mode,
    ) -> Result<(), Error> {
        let config = self.config().await?;
        let key = at(Owner::Message(message.clone()), &Stored::key(&target));
        let stored: Option<Stored> = self.get(key).await?;
        let job = Job {
            id: self.next(),
            text,
            target,
            mode,
            config,
        };
        let started = self
            .bands
            .borrow_mut()
            .start(message.clone(), &job.text, &job.target, mode == Mode::Asked)
            .map(ui::band);
        let Some(pending) = started else {
            return Ok(());
        };
        // From here on the answer must come, or the band could not be asked
        // for again.
        let answer = {
            let mut accounts = self.accounts.borrow_mut();
            let jobs = accounts.entry(message.account.clone()).or_default();
            known(&job, stored.as_ref(), &mut jobs.cache)
        };
        if let Some((answer, keep)) = answer {
            self.finish(&message, &job, Ok(answer), keep).await;
            return Ok(());
        }
        let drawing = self.draw(&message, pending, Keep::Session);
        let _ = self.logged("a band", drawing).await;
        let core = Rc::clone(&self);
        self.spawn(async move { core.follow_job(message, job).await });
        Ok(())
    }

    async fn follow_job(self: Rc<Self>, message: MessageRef, job: Job) {
        let Some(result) = self.ask(&message.account, job.clone()).await else {
            // Dropped from a full queue: asked for again if it still shows.
            if self.bands.borrow_mut().dropped(&message) {
                self.ask_again(&message).await;
            }
            return;
        };
        // A tree belongs to the text of the moment it is set.
        if let Ok(now) = self.text_of(&message).await
            && now.as_ref() != Some(&job.text)
        {
            let asked = job.mode == Mode::Asked;
            let ours = self.bands.borrow_mut().finish(
                &message,
                &job.target,
                &digest(&job.text),
                asked,
                result,
            );
            if ours.is_some() {
                self.ask_again(&message).await;
            }
            return;
        }
        self.finish(&message, &job, result, true).await;
    }

    async fn ask_again(&self, message: &MessageRef) {
        let drawing = self.draw(message, None, Keep::Session);
        let _ = self.logged("a band", drawing).await;
    }

    async fn finish(
        &self,
        message: &MessageRef,
        job: &Job,
        result: Result<Answer, String>,
        keep: bool,
    ) {
        let asked = job.mode == Mode::Asked;
        let source = digest(&job.text);
        let of = || Owner::Message(message.clone());
        let mut ops = Vec::new();
        if let Ok(answer) = &result
            && keep
        {
            let stored = Stored {
                target: job.target.clone(),
                source: source.clone(),
                answer: answer.clone(),
            };
            ops.push(put(of(), &Stored::key(&job.target), &stored));
        }
        let band = self
            .bands
            .borrow_mut()
            .finish(message, &job.target, &source, asked, result);
        if let Some(Band {
            status: Status::Done(Answer::Text(_)),
            target,
            ..
        }) = &band
        {
            let target = target.clone();
            ops.push(put(of(), BAND, &Shown { target, asked }));
        }
        if !ops.is_empty()
            && let Err(error) = self.batch(ops).await
        {
            self.log("a translation could not be kept", &error);
            if error.code == code::GONE {
                return;
            }
        }
        let Some(band) = band else {
            return;
        };
        let keep = match band.status {
            Status::Done(Answer::Text(_)) => Keep::Stored,
            Status::Done(Answer::Same) if !asked => Keep::Stored,
            _ => Keep::Session,
        };
        let drawing = self.draw(message, ui::band(&band), keep);
        let _ = self.logged("a band", drawing).await;
    }

    async fn draw(
        &self,
        message: &MessageRef,
        tree: Option<Node>,
        keep: Keep,
    ) -> Result<(), Error> {
        let key = UiKey::Message(message.clone());
        self.set_tree(MESSAGE_BAND, key, tree.and_then(band), keep)
            .await
    }

    async fn draw_stored(&self, message: &MessageRef, stored: Stored) -> Result<(), Error> {
        let tree = ui::band(&Band {
            target: stored.target,
            source: stored.source,
            status: Status::Done(stored.answer),
            asked: false,
        });
        self.draw(message, tree, Keep::Stored).await
    }

    async fn text_of(&self, message: &MessageRef) -> Result<Option<String>, Error> {
        Ok(self.texts(vec![message.clone()]).await?.pop().flatten())
    }

    /// The text of each message, as many as asked.
    async fn texts(&self, messages: Vec<MessageRef>) -> Result<Vec<Option<String>>, Error> {
        let found: Messages = self
            .call(HostCall::MessagesRead(ReadMessages { messages }))
            .await?;
        Ok(found
            .messages
            .iter()
            .map(|found| match found {
                Found::Message(message) => translatable(&message.content).map(str::to_owned),
                Found::Error(_) => None,
            })
            .collect())
    }

    async fn shown(&self) -> Result<Vec<(MessageRef, Shown)>, Error> {
        let records = self.list(None, BAND).await?;
        Ok(records
            .into_iter()
            .filter_map(|record| match record.at.owner {
                Owner::Message(message) => {
                    Some((message, serde_json::from_value(record.value).ok()?))
                }
                _ => None,
            })
            .collect())
    }

    /// Draws every stored band again, but those of messages edited since, and
    /// those the user hid meanwhile: a stored tree would show them again.
    pub(super) async fn redraw_bands(&self) -> Result<(), Error> {
        let shown = self.shown().await?;
        for some in shown.chunks(PAGE) {
            let messages = some.iter().map(|(message, _)| message.clone()).collect();
            let texts = self.texts(messages).await?;
            for ((message, shown), text) in some.iter().zip(texts) {
                let key = Stored::key(&shown.target);
                let stored: Option<Stored> =
                    self.get(at(Owner::Message(message.clone()), &key)).await?;
                if let Some(stored) = stored
                    && text.is_some_and(|text| digest(&text) == stored.source)
                    && !self.bands.borrow().is_hidden(message)
                {
                    let drawing = self.draw_stored(message, stored);
                    let _ = self.logged("a band", drawing).await;
                }
            }
        }
        Ok(())
    }

    /// Our language changed, in one chat or in all: automatic translations
    /// into another one go, and what is on screen is asked for again.
    pub(super) async fn retarget(&self, only: Option<&ChatRef>) -> Result<(), Error> {
        let mut mine: HashMap<ChatRef, Option<String>> = HashMap::new();
        for (message, shown) in self.shown().await? {
            let chat = chat_of(&message);
            if shown.asked || only.is_some_and(|only| *only != chat) {
                continue;
            }
            if !mine.contains_key(&chat) {
                let languages = self.languages(&chat).await?;
                mine.insert(chat.clone(), languages.map(|languages| languages.mine));
            }
            if let Some(Some(mine)) = mine.get(&chat)
                && !same_language(mine, &shown.target)
            {
                let gone = Op::Delete(at(Owner::Message(message.clone()), BAND));
                let _ = self.logged("a band", self.batch(vec![gone])).await;
                let drawing = self.draw(&message, None, Keep::Stored);
                let _ = self.logged("a band", drawing).await;
            }
        }
        self.refresh(MESSAGE_BAND, only).await
    }
}
