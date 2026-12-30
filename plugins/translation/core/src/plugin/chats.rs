//! The languages of a chat, and what shows them: the menus and the line above
//! the message box.

use parlo_plugin_types::{
    ChatRef, Error, Keep, Owner, SetSetting, SettingsChanged, Tree, UiKey, draft,
};
use serde_json::{Value, json};

use super::{Core, EVERY, app, band, put};
use crate::host::HostCall;
use crate::outgoing::{NO_CONTACT, auto_translation};
use crate::ui::{self, CHAT_MENU, MESSAGE_BAND, MESSAGE_MENU};
use crate::{ChatLanguages, NO_PROVIDER, Settings};

/// Of the app: the interface language the menus were made in.
pub(super) const MENUS: &str = "menus";
/// Of the app: the languages last chosen.
pub(super) const RECENT: &str = "recent";
/// Of a chat that has a menu and a line of its own.
pub(super) const LANGUAGES: &str = "languages";

const ENABLED: &str = "enabled";
const PROVIDER: &str = "provider";
const AUTO: &str = "auto";
const CONTACT: &str = "contact-language";
const MINE: &str = "chat-language";
const MY_LANGUAGE: &str = "my-language";

impl Core {
    /// A chat's automatic translation, when it is on, with our language
    /// filled in.
    pub(super) async fn languages(&self, chat: &ChatRef) -> Result<Option<ChatLanguages>, Error> {
        let languages = self.chat_languages(chat).await?;
        let settings = Settings {
            // A chat's switch keeps its value while the plugin's own is off.
            enabled: self.setting(ENABLED, None).await?,
            my_language: self.setting(MY_LANGUAGE, None).await?,
            ..Settings::default()
        };
        Ok(auto_translation(
            &settings,
            Some(&languages),
            &self.locale().await?,
        ))
    }

    async fn chat_languages(&self, chat: &ChatRef) -> Result<ChatLanguages, Error> {
        Ok(ChatLanguages {
            on: self.setting(AUTO, Some(chat)).await?,
            contact: self.setting(CONTACT, Some(chat)).await?,
            mine: self.setting(MINE, Some(chat)).await?,
        })
    }

    /// What the language pickers are made from.
    async fn pickers(&self) -> Result<Settings, Error> {
        Ok(Settings {
            my_language: self.setting(MY_LANGUAGE, None).await?,
            recent: self.get(app(RECENT)).await?.unwrap_or_default(),
            ..Settings::default()
        })
    }

    /// The trees that are the same everywhere.
    pub(super) async fn publish(&self) -> Result<(), Error> {
        let locale = self.locale().await?;
        self.publish_menus(&locale).await?;
        self.set_tree(draft::POLL_BAND, EVERY, band(ui::poll_note()), Keep::Stored)
            .await?;
        self.draw_usage(None).await?;
        self.batch(vec![put(Owner::default(), MENUS, &locale)])
            .await
    }

    async fn publish_menus(&self, locale: &str) -> Result<(), Error> {
        let settings = self.pickers().await?;
        let choices = settings.choices(locale);
        let menu = Some(Tree::Menu(ui::message_menu(&choices)));
        self.set_tree(MESSAGE_MENU, EVERY, menu, Keep::Stored)
            .await?;
        let nothing = ChatLanguages::default();
        let menu = ui::chat_menu(&choices, &nothing, &settings.mine(locale));
        self.set_tree(CHAT_MENU, EVERY, Some(Tree::Menu(menu)), Keep::Stored)
            .await
    }

    /// A chat on screen has no line yet.
    pub(super) async fn chat_needed(&self, chat: &ChatRef) -> Result<(), Error> {
        if self.chat_languages(chat).await? != ChatLanguages::default() {
            return self.draw_chat(chat).await;
        }
        // One that never translated keeps the menu of every chat.
        let key = UiKey::Chat(chat.clone());
        self.set_tree(draft::COMPOSER_BAND, key, None, Keep::Stored)
            .await
    }

    /// The menu of one chat, and the line that says it translates, or that it
    /// is on and cannot.
    pub(super) async fn draw_chat(&self, chat: &ChatRef) -> Result<(), Error> {
        let locale = self.locale().await?;
        let settings = self.pickers().await?;
        let current = self.chat_languages(chat).await?;
        let enabled = Settings {
            enabled: true,
            ..settings.clone()
        };
        let auto = auto_translation(&enabled, Some(&current), &locale);
        self.batch(vec![put(Owner::Chat(chat.clone()), LANGUAGES, &true)])
            .await?;
        let mine = match current.mine.trim() {
            "" => settings.mine(&locale),
            mine => mine.to_owned(),
        };
        let menu = ui::chat_menu(&settings.choices(&locale), &current, &mine);
        let key = || UiKey::Chat(chat.clone());
        self.set_tree(CHAT_MENU, key(), Some(Tree::Menu(menu)), Keep::Stored)
            .await?;
        let provider: String = self.setting(PROVIDER, None).await?;
        let line = match &auto {
            None if current.on => Some(ui::chat_problem(NO_CONTACT)),
            Some(_) if provider.is_empty() => Some(ui::chat_problem(NO_PROVIDER)),
            auto => auto.as_ref().map(ui::chat_line),
        };
        let line = line.and_then(band);
        self.set_tree(draft::COMPOSER_BAND, key(), line, Keep::Stored)
            .await
    }

    pub(super) async fn draw_chats(&self) {
        let Some(records) = self.logged("the chats", self.list(None, LANGUAGES)).await else {
            return;
        };
        for record in records {
            if let Owner::Chat(chat) = record.at.owner {
                let _ = self.logged("a chat", self.draw_chat(&chat)).await;
            }
        }
    }

    /// Puts a language chosen for a message first in the menus.
    pub(super) async fn remember(&self, language: &str) {
        let work = async {
            let locale = self.locale().await?;
            let mut settings = self.pickers().await?;
            let before = settings.recent.clone();
            settings.remember(language);
            if settings.recent == before {
                return Ok(false);
            }
            self.batch(vec![put(Owner::default(), RECENT, &settings.recent)])
                .await?;
            self.publish_menus(&locale).await?;
            Ok(true)
        };
        if self.logged("the last languages", work).await == Some(true) {
            self.draw_chats().await;
        }
    }

    pub(super) async fn set_contact(
        &self,
        chat: &ChatRef,
        language: &str,
        cause: &str,
    ) -> Result<(), Error> {
        if language.is_empty() {
            return Ok(());
        }
        // The language first: the chat never translates without one.
        self.set_setting(chat, CONTACT, json!(language), cause)
            .await?;
        self.set_setting(chat, AUTO, json!(true), cause).await?;
        self.draw_chat(chat).await?;
        self.retarget(Some(chat)).await
    }

    pub(super) async fn set_mine(
        &self,
        chat: &ChatRef,
        language: &str,
        cause: &str,
    ) -> Result<(), Error> {
        if language.is_empty() {
            return Ok(());
        }
        self.set_setting(chat, MINE, json!(language), cause).await?;
        self.draw_chat(chat).await?;
        self.retarget(Some(chat)).await
    }

    /// The languages stay for the next time.
    pub(super) async fn turn_off(&self, chat: &ChatRef, cause: &str) -> Result<(), Error> {
        self.set_setting(chat, AUTO, json!(false), cause).await?;
        self.draw_chat(chat).await
    }

    /// `cause` is the `ui.action` in which the user asked for it.
    async fn set_setting(
        &self,
        chat: &ChatRef,
        key: &str,
        value: Value,
        cause: &str,
    ) -> Result<(), Error> {
        self.call(HostCall::StoreSetSetting(SetSetting {
            key: key.to_owned(),
            chat: Some(chat.clone()),
            value,
            cause: Some(cause.to_owned()),
        }))
        .await
    }

    /// The user changed a setting in Parlo's own controls.
    pub(super) async fn settings_changed(&self, changed: SettingsChanged) -> Result<(), Error> {
        match (changed.key.as_str(), &changed.chat) {
            (AUTO | CONTACT | MINE, Some(chat)) => {
                self.draw_chat(chat).await?;
                self.retarget(Some(chat)).await
            }
            (MY_LANGUAGE, _) => {
                let locale = self.locale().await?;
                self.publish_menus(&locale).await?;
                self.draw_chats().await;
                self.retarget(None).await
            }
            (PROVIDER, _) => {
                self.draw_chats().await;
                Ok(())
            }
            _ => self.refresh(MESSAGE_BAND, None).await,
        }
    }
}
