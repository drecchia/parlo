//! The scenarios the user writes: the global one in Settings, and a chat's own
//! in its dialog.

use parlo_plugin_types::{Chat, Close, Open};

use super::*;
use crate::scenario::Saved;

impl<H: Host> Plugin<H> {
    pub(super) async fn save_global(&self, text: Option<&str>) -> Result<Option<Later>, Error> {
        let text = text.ok_or_else(unknown_action)?;
        let mut settings = self.settings(None).await?;
        let saved = scenario::save_global(&mut settings, text);
        if saved == Err(crate::SCENARIO_TOO_LONG) {
            self.toast(crate::SCENARIO_TOO_LONG.into(), Tone::Danger)
                .await;
            return Ok(None);
        }
        self.set_setting("scenario", None, settings.scenario.into())
            .await?;
        // A save is what tries a failed compilation again.
        self.write(vec![Op::Delete(records::of_app(records::FAILED))])
            .await?;
        self.draw_global().await?;
        Ok(saved.is_ok().then_some(Later::Compile(None)))
    }

    /// Ties the threshold to the classifier in use.
    pub(super) async fn review_threshold(&self) -> Result<(), Error> {
        let settings = self.settings(None).await?;
        let in_use = InUse {
            threshold_model: settings.threshold_for(),
            compiled: settings.compiled,
        };
        self.write(vec![put(records::of_app(records::IN_USE), in_use)])
            .await
    }

    pub(super) async fn scenario_action(
        &self,
        chat: &ChatRef,
        action: &str,
        text: Option<&str>,
        cause: &str,
    ) -> Result<Option<Later>, Error> {
        match action {
            view::EDIT_SCENARIO => self.open_editor(chat, cause, false).await?,
            view::START_FROM_GLOBAL => self.open_editor(chat, cause, true).await?,
            view::ASK_REMOVE => self.ask_remove(chat, cause).await?,
            view::REMOVE => {
                self.remove(chat).await?;
                self.close(chat).await?;
            }
            view::CLOSE => self.close(chat).await?,
            view::SAVE => {
                let text = text.ok_or_else(unknown_action)?;
                return self.save(chat, text).await;
            }
            _ => return Err(unknown_action()),
        }
        Ok(None)
    }

    pub(super) async fn open_editor(
        &self,
        chat: &ChatRef,
        cause: &str,
        from_global: bool,
    ) -> Result<(), Error> {
        let name = self.host.call(HostCall::GetChat(chat.clone())).await?;
        let Chat { name, .. } = serde_json::from_value(name).map_err(|_| unreadable())?;
        let standing = self.standing(Some(chat)).await?;
        let own = standing.own.as_ref();
        let value = match own {
            Some(own) => own.text.as_str(),
            None if from_global => standing.settings.scenario.trim(),
            None => "",
        };
        let state = self.state(&standing, Some(chat));
        let tree = view::editor(&name, &standing.settings, own, state, value);
        self.open(chat, "Tone guard scenario", tree, cause).await
    }

    async fn ask_remove(&self, chat: &ChatRef, cause: &str) -> Result<(), Error> {
        let text = self.text("chat-scenario", Some(chat)).await?;
        let text = text.trim();
        if text.is_empty() {
            return self.close(chat).await;
        }
        let tree = view::confirm_remove(text);
        self.open(chat, "Remove this chat's scenario?", tree, cause)
            .await
    }

    async fn open(
        &self,
        chat: &ChatRef,
        title: &str,
        tree: Node,
        cause: &str,
    ) -> Result<(), Error> {
        let open = Open {
            anchor: draft::DIALOG.to_owned(),
            key: UiKey::Chat(chat.clone()),
            title: title.into(),
            tree,
            cause: Some(cause.to_owned()),
        };
        self.host.call(HostCall::Open(open)).await.map(drop)
    }

    async fn close(&self, chat: &ChatRef) -> Result<(), Error> {
        let close = Close {
            anchor: draft::DIALOG.to_owned(),
            key: UiKey::Chat(chat.clone()),
        };
        self.host.call(HostCall::Close(close)).await.map(drop)
    }

    async fn save(&self, chat: &ChatRef, text: &str) -> Result<Option<Later>, Error> {
        let before = self.text("chat-scenario", Some(chat)).await?;
        let before = Some(before.trim()).filter(|before| !before.is_empty());
        let settings = self.settings(None).await?;
        let kept = self.kept(Some(&chat.account)).await?;
        let known = kept.iter().filter_map(|(_, kept)| kept.compiled.as_ref());
        // An error leaves the dialog open, with what was typed.
        let saved = match scenario::save(&settings, known, before, text) {
            Ok(saved) => saved,
            Err(error) => {
                self.toast(error.into(), Tone::Danger).await;
                return Ok(None);
            }
        };
        match saved {
            Saved::Removed => {
                if before.is_some() {
                    self.remove(chat).await?;
                }
                self.close(chat).await?;
                return Ok(None);
            }
            Saved::Unchanged => {
                // A save is what tries a failed compilation again.
                let mine = kept.into_iter().find(|(owner, _)| owner == chat);
                if let Some((_, mine)) = mine.filter(|(_, mine)| mine.failed.is_some()) {
                    let mine = Kept {
                        failed: None,
                        ..mine
                    };
                    self.write(vec![put(records::of_chat(chat), mine)]).await?;
                }
            }
            Saved::New(own) => {
                self.set_setting("chat-scenario", Some(chat), own.text.into())
                    .await?;
                let known = own.compiled.is_some();
                let mine = Kept {
                    compiled: own.compiled,
                    failed: None,
                };
                self.write(vec![put(records::of_chat(chat), mine)]).await?;
                if known {
                    self.toast("This chat's scenario was saved".into(), Tone::Success)
                        .await;
                }
            }
        }
        self.close(chat).await?;
        self.draw_chat(chat).await?;
        Ok(Some(Later::Compile(Some(chat.clone()))))
    }

    async fn remove(&self, chat: &ChatRef) -> Result<(), Error> {
        self.set_setting("chat-scenario", Some(chat), Value::Null)
            .await?;
        self.write(vec![Op::Delete(records::of_chat(chat))]).await?;
        self.draw_chat(chat).await?;
        self.toast(
            "This chat uses the global scenario again".into(),
            Tone::Neutral,
        )
        .await;
        Ok(())
    }
}
