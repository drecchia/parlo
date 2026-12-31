//! The tools each chat's people may ask, and what shows it. The host draws
//! the checks and keeps them.

use parlo_plugin_types::{
    ChatRef, Choices, Error, Label, Op, Owner, RecordRef, SettingRef, SettingsChanged, Tone, UiKey,
    draft,
};

use super::{Core, put};
use crate::host::HostCall;
use crate::tool_mentions::answers;
use crate::{texts, ui};

pub(super) const TOOLS: &str = "tools";
const ALLOWED: &str = "allowed";
/// Of a chat that shows the mark.
const BADGE: &str = "badge";

impl Core {
    /// The tools this chat's people may ask, each with since when.
    pub(super) async fn allowed(&self, chat: &ChatRef) -> Result<Choices, Error> {
        let setting = SettingRef {
            key: ALLOWED.to_owned(),
            chat: Some(chat.clone()),
        };
        let choices: Option<Choices> = self.call(HostCall::StoreSetting(setting)).await?;
        Ok(choices.unwrap_or_default())
    }

    /// Why this chat's people get no answer from a tool any more: the user may
    /// take it away while it is being asked.
    pub(super) async fn taken_away(
        &self,
        chat: &ChatRef,
        item: &str,
        tool: &str,
    ) -> Result<Option<Label>, Error> {
        let tools = self.tools().await?;
        let Some(known) = tools.iter().find(|known| known.id == item) else {
            return Ok(Some(texts::REMOVED.into()));
        };
        if answers(known) && self.allowed(chat).await?.contains_key(item) {
            return Ok(None);
        }
        let chat = self.chat_name(chat).await;
        Ok(Some(texts::tool_switched(&chat, tool, false)))
    }

    pub(super) async fn settings_changed(&self, changed: SettingsChanged) -> Result<(), Error> {
        if matches!(changed.key.as_str(), TOOLS | ALLOWED) {
            let account = changed.chat.as_ref().map(|chat| &*chat.account);
            let _ = self
                .logged("the replies that wait", self.take_back(account))
                .await;
        }
        match (changed.key.as_str(), changed.chat) {
            (TOOLS, _) => {
                self.publish_tools(&self.tools().await?).await?;
                // The checks of a tool that was removed are gone.
                self.redraw_badges().await
            }
            (ALLOWED, Some(chat)) => {
                self.draw_badge(&chat).await?;
                self.say_switched(&chat, changed.item.as_deref()).await
            }
            _ => Ok(()),
        }
    }

    /// Says what a chat's people may, or may no longer, ask.
    async fn say_switched(&self, chat: &ChatRef, item: Option<&str>) -> Result<(), Error> {
        let allowed = self.allowed(chat).await?;
        let text = match item {
            Some(item) => {
                let tools = self.tools().await?;
                let Some(tool) = tools.iter().find(|tool| tool.id == item) else {
                    return Ok(());
                };
                let on = allowed.contains_key(item);
                texts::tool_switched(&self.chat_name(chat).await, tool.fields.name(), on)
            }
            None if allowed.is_empty() => texts::chat_cleared(&self.chat_name(chat).await),
            None => return Ok(()),
        };
        self.toast(text, Tone::Neutral, None).await;
        Ok(())
    }

    pub(super) async fn draw_badge(&self, chat: &ChatRef) -> Result<(), Error> {
        // What an older look at the setting says never lands on a newer one.
        let _turn = self.drawing.turn().await;
        let of = || Owner::Chat(chat.clone());
        let key = UiKey::Chat(chat.clone());
        if self.allowed(chat).await?.is_empty() {
            self.set_tree(draft::CHAT_BADGE, key, None).await?;
            return self
                .batch(vec![Op::Delete(RecordRef::new(of(), BADGE))])
                .await;
        }
        self.batch(vec![put(of(), BADGE, &true)]).await?;
        self.set_tree(draft::CHAT_BADGE, key, Some(ui::badge()))
            .await
    }

    pub(super) async fn redraw_badges(&self) -> Result<(), Error> {
        for record in self.list(None, BADGE).await? {
            if let Owner::Chat(chat) = record.at.owner {
                let _ = self.logged("a mark", self.draw_badge(&chat)).await;
            }
        }
        Ok(())
    }
}
