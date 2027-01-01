//! Chats and people: `whatsapp_list_chats`, `whatsapp_get_contact`,
//! `whatsapp_mark_read`, and which chat the other tools are about.

use icu_normalizer::DecomposingNormalizerBorrowed;
use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;
use parlo_plugin_types::{
    Chat, ChatKind, ChatPage, ChatRef, Contact, Error, GetContact, ListChats, LookedUp,
    LookupPhone, MarkRead, MarkedRead, code,
};
use serde::Deserialize;
use serde_json::json;

use crate::answers::{ChatSummary, UNTRUSTED_NOTICE};
use crate::host::HostCall;
use crate::permissions::Write;
use crate::phone::{Target, direct_chat_id, normalize_phone, parse_target, phone_of};
use crate::plugin::Core;
use crate::tools::{Answer, Caller, ToolError};

const CHATS: usize = 50;
const MOST_CHATS: usize = 200;

#[derive(Deserialize)]
pub(crate) struct ListAsked {
    account_id: Option<String>,
    limit: Option<u32>,
    query: Option<String>,
    include_archived: Option<bool>,
}

#[derive(Deserialize)]
pub(crate) struct ContactAsked {
    account_id: Option<String>,
    phone: Option<String>,
    chat_id: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct MarkAsked {
    account_id: Option<String>,
    chat_id: Option<String>,
    phone: Option<String>,
    send_receipts: Option<bool>,
}

/// How many to give: at least one, at most `most`.
pub(crate) fn limit(asked: Option<u32>, usual: usize, most: usize) -> usize {
    asked.map_or(usual, |limit| limit as usize).clamp(1, most)
}

/// A name as it is searched: without accents, in small letters, and with the
/// letters that have two small forms as one. The window searches the same way.
fn search_key(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let kinds = CodePointMapData::<GeneralCategory>::new();
    let bare: String = DecomposingNormalizerBorrowed::new_nfd()
        .normalize_iter(text.chars())
        .filter(|letter| kinds.get(*letter) != GeneralCategory::NonspacingMark)
        .collect();
    let mut key = String::with_capacity(bare.len());
    for letter in bare.to_lowercase().chars() {
        match letter {
            'ß' => key.push_str("ss"),
            'ς' => key.push('σ'),
            'ı' => key.push('i'),
            other => key.push(other),
        }
    }
    key
}

/// Whether the error says that there is no such chat or person.
fn is_nobody(error: &Error) -> bool {
    [code::GONE, code::NOT_FOUND, code::INVALID_PARAMS].contains(&error.code.as_str())
}

/// What Parlo says of a chat.
enum Seen {
    Chat(Chat),
    Nothing,
    /// There is one, and the plugin may not see it. No answer may tell this
    /// from [`Seen::Nothing`].
    Hidden,
}

impl Core {
    /// Every chat of an account, in the order of the chat list.
    pub(crate) async fn chats(&self, account: &str) -> Result<Vec<Chat>, ToolError> {
        let mut chats = Vec::new();
        let mut after = None;
        loop {
            let page = HostCall::ChatsList(ListChats {
                account: account.to_owned(),
                limit: 200,
                after,
            });
            let page: ChatPage = self
                .call(page)
                .await
                .map_err(|error| ToolError::of(&error))?;
            chats.extend(page.chats);
            after = page.after;
            if after.is_none() {
                return Ok(chats);
            }
        }
    }

    async fn look(&self, account: &str, id: &str) -> Result<Seen, ToolError> {
        let chat = ChatRef {
            account: account.to_owned(),
            chat: id.to_owned(),
        };
        match self.call(HostCall::ChatsGet(chat)).await {
            Ok(chat) => Ok(Seen::Chat(chat)),
            Err(error) if error.code == code::OUT_OF_SCOPE => Ok(Seen::Hidden),
            Err(error) if is_nobody(&error) => Ok(Seen::Nothing),
            Err(error) => Err(ToolError::of(&error)),
        }
    }

    /// The chat with this id. One that may not be seen looks like none.
    pub(crate) async fn chat(&self, account: &str, id: &str) -> Result<Option<Chat>, ToolError> {
        Ok(match self.look(account, id).await? {
            Seen::Chat(chat) => Some(chat),
            Seen::Nothing | Seen::Hidden => None,
        })
    }

    /// The id of whoever has this number. Asks nobody.
    pub(crate) async fn chat_of(&self, account: &str, digits: &str) -> Result<String, ToolError> {
        let asked = HostCall::ChatsLookupPhone(LookupPhone {
            account: account.to_owned(),
            to: digits.to_owned(),
            ask: false,
        });
        let LookedUp { chat, .. } = self
            .call(asked)
            .await
            .map_err(|error| ToolError::of(&error))?;
        Ok(chat.unwrap_or_else(|| direct_chat_id(digits)))
    }

    /// The chat a tool is about, which has to be there already.
    pub(crate) async fn existing_chat(
        &self,
        account: &str,
        chat_id: Option<&str>,
        phone: Option<&str>,
    ) -> Result<Chat, ToolError> {
        let id = match parse_target(chat_id, phone)? {
            Target::Chat(id) => id,
            Target::Phone(digits) => self.chat_of(account, &digits).await?,
        };
        let chat = self.chat(account, &id).await?;
        chat.ok_or_else(ToolError::no_such_chat)
    }

    pub(crate) async fn list_chats(&self, caller: &Caller, asked: ListAsked) -> Answer {
        let account = self.account(caller, asked.account_id.as_deref()).await?;
        self.ready(caller, &account).await?;
        let limit = limit(asked.limit, CHATS, MOST_CHATS);
        let query = asked.query.as_deref().map(str::trim);
        let needle = query.filter(|query| !query.is_empty()).map(search_key);
        let digits = needle.as_deref().and_then(normalize_phone);
        let archived = asked.include_archived.unwrap_or(false);
        let mut chats = self.chats(&account).await?;
        chats.retain(|chat| {
            (archived || !chat.archived)
                && needle.as_deref().is_none_or(|needle| {
                    search_key(&chat.name).contains(needle)
                        || digits.is_some() && phone_of(&chat.chat.chat) == digits.as_deref()
                })
        });
        let matching = chats.len();
        chats.truncate(limit);
        let chats: Vec<_> = chats.into_iter().map(ChatSummary::from).collect();
        Ok(json!({
            "account_id": account,
            "total_matching": matching,
            "returned": chats.len(),
            "chats": chats,
            "untrusted_content_notice": UNTRUSTED_NOTICE,
        }))
    }

    pub(crate) async fn get_contact(&self, caller: &Caller, asked: ContactAsked) -> Answer {
        let account = self.account(caller, asked.account_id.as_deref()).await?;
        self.ready(caller, &account).await?;
        let (id, chat) = match parse_target(asked.chat_id.as_deref(), asked.phone.as_deref())? {
            Target::Chat(id) => {
                let chat = self.look(&account, &id).await?;
                (id, chat)
            }
            Target::Phone(digits) => {
                let chat = self.chat_of(&account, &digits).await?;
                let chat = self.look(&account, &chat).await?;
                (direct_chat_id(&digits), chat)
            }
        };
        // Of a chat that may not be seen, nothing is said, not even its name.
        let contact = match &chat {
            Seen::Hidden => None,
            _ => self.contact(&account, &id).await?,
        };
        let chat = match chat {
            Seen::Chat(chat) => Some(chat),
            _ => None,
        };
        let named = |name: Option<String>| name.filter(|name| !name.trim().is_empty());
        let (saved, first, profile) = contact.map_or((None, None, None), |contact| {
            (
                named(contact.saved_name),
                named(contact.first_name),
                named(contact.profile_name),
            )
        });
        let display = saved
            .as_ref()
            .or(profile.as_ref())
            .or(chat.as_ref().map(|chat| &chat.name));
        let Some(display) = display else {
            return Err(ToolError::not_found(
                "Parlo has no contact or chat for this. It only knows people from the phone's \
                 address book and from chats.",
            ));
        };
        Ok(json!({
            "account_id": account,
            "id": id,
            "phone": phone_of(&id),
            "display_name": display,
            "profile_name": profile,
            "saved_name": saved,
            "first_name": first,
            "in_address_book": saved.is_some(),
            "chat_id": chat.as_ref().map(|chat| &chat.chat.chat),
            "is_group": chat.as_ref().is_some_and(|chat| chat.kind == ChatKind::Group),
            "untrusted_content_notice": UNTRUSTED_NOTICE,
        }))
    }

    async fn contact(&self, account: &str, id: &str) -> Result<Option<Contact>, ToolError> {
        let asked = HostCall::ChatsContact(GetContact {
            account: account.to_owned(),
            id: id.to_owned(),
        });
        match self.call(asked).await {
            Ok(contact) => Ok(Some(contact)),
            Err(error) if is_nobody(&error) || error.code == code::OUT_OF_SCOPE => Ok(None),
            Err(error) => Err(ToolError::of(&error)),
        }
    }

    pub(crate) async fn mark_read(&self, caller: &Caller, asked: MarkAsked) -> Answer {
        self.permissions(caller).await?.check(Write::ReadMark)?;
        let account = self.account(caller, asked.account_id.as_deref()).await?;
        self.ready(caller, &account).await?;
        let (id, phone) = (asked.chat_id.as_deref(), asked.phone.as_deref());
        let chat = self.existing_chat(&account, id, phone).await?.chat.chat;
        let receipts = asked.send_receipts.unwrap_or(false);
        let mark = HostCall::ManageMarkRead(MarkRead {
            account: account.clone(),
            chat: chat.clone(),
            receipts,
        });
        let MarkedRead { unread } = self
            .call(mark)
            .await
            .map_err(|error| ToolError::of(&error))?;
        Ok(json!({
            "success": true,
            "account_id": account,
            "chat_id": chat,
            "unread_count": unread,
            "receipts_sent": receipts,
            "error": null,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::search_key;

    #[test]
    fn names_are_searched_without_accents_and_in_any_case() {
        assert_eq!(search_key("Team Álvaro"), "team alvaro");
        assert_eq!(search_key("ÇAĞRI Aydın İzmir"), "cagri aydin izmir");
        assert_eq!(search_key("Weiß"), search_key("WEISS"));
        assert_eq!(search_key("ΟΔΟΣ"), search_key("οδος"));
    }
}
