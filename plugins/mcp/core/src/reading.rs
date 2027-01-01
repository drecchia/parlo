//! `whatsapp_get_messages` and `whatsapp_search_messages`.

use std::collections::HashMap;

use parlo_plugin_types::{MessagePage, QueryMessages, code};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::answers::{MessageOut, UNTRUSTED_NOTICE};
use crate::contacts::limit;
use crate::host::HostCall;
use crate::plugin::Core;
use crate::time::{TimeBound, zone};
use crate::tools::{Answer, Caller, ToolError};

const MESSAGES: usize = 30;
const MOST_MESSAGES: usize = 200;
const HITS: usize = 20;
/// In one chat, and in all of them.
const MOST_HITS: usize = 80;
const MOST_HITS_EVERYWHERE: usize = 50;
/// In characters.
const LONGEST_QUERY: usize = 500;

#[derive(Deserialize)]
pub(crate) struct MessagesAsked {
    account_id: Option<String>,
    chat_id: Option<String>,
    phone: Option<String>,
    limit: Option<u32>,
    before: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct SearchAsked {
    account_id: Option<String>,
    query: String,
    chat_id: Option<String>,
    limit: Option<u32>,
    from: Option<TimeBound>,
    until: Option<TimeBound>,
}

impl Core {
    pub(crate) async fn get_messages(&self, caller: &Caller, asked: MessagesAsked) -> Answer {
        let account = self.account(caller, asked.account_id.as_deref()).await?;
        self.ready(caller, &account).await?;
        let (id, phone) = (asked.chat_id.as_deref(), asked.phone.as_deref());
        let chat = self.existing_chat(&account, id, phone).await?;
        let before = asked.before.as_deref().map(str::trim);
        let before = before.filter(|before| !before.is_empty());
        let page = HostCall::MessagesQuery(QueryMessages {
            account: account.clone(),
            chat: Some(chat.chat.chat.clone()),
            limit: limit(asked.limit, MESSAGES, MOST_MESSAGES),
            after: before.map(str::to_owned),
            ..QueryMessages::default()
        });
        let page: MessagePage = self.call(page).await.map_err(|error| {
            if before.is_some() && error.code == code::INVALID_PARAMS {
                ToolError::invalid("before must be the next_before value of an earlier answer.")
            } else {
                ToolError::of(&error)
            }
        })?;
        let newest_last = page.messages.into_iter().rev();
        let messages: Vec<_> = newest_last.map(MessageOut::from).collect();
        Ok(json!({
            "account_id": account,
            "chat_id": chat.chat.chat,
            "chat_name": chat.name,
            "returned": messages.len(),
            "messages": messages,
            "next_before": page.after,
            "untrusted_content_notice": UNTRUSTED_NOTICE,
        }))
    }

    pub(crate) async fn search_messages(&self, caller: &Caller, asked: SearchAsked) -> Answer {
        let account = self.account(caller, asked.account_id.as_deref()).await?;
        self.ready(caller, &account).await?;
        let query = asked.query.trim();
        if query.is_empty() {
            return Err(ToolError::invalid("query must not be empty."));
        }
        if query.chars().count() > LONGEST_QUERY {
            return Err(ToolError::invalid(format!(
                "query is longer than {LONGEST_QUERY} characters."
            )));
        }
        let (since, until) = self.range(asked.from, asked.until).await?;
        let chat = asked.chat_id.as_deref().map(str::trim);
        let chat = match chat.filter(|id| !id.is_empty()) {
            Some(id) => Some(self.existing_chat(&account, Some(id), None).await?),
            None => None,
        };
        let most = match chat {
            Some(_) => MOST_HITS,
            None => MOST_HITS_EVERYWHERE,
        };
        let page = HostCall::MessagesQuery(QueryMessages {
            account: account.clone(),
            chat: chat.as_ref().map(|chat| chat.chat.chat.clone()),
            text: Some(query.to_owned()),
            since,
            until,
            limit: limit(asked.limit, HITS, most),
            ..QueryMessages::default()
        });
        let page: MessagePage = self
            .call(page)
            .await
            .map_err(|error| ToolError::of(&error))?;
        let mut names: HashMap<String, Option<String>> = HashMap::new();
        if let Some(chat) = chat {
            names.insert(chat.chat.chat, Some(chat.name));
        }
        let mut results = Vec::new();
        for message in page.messages {
            let id = &message.message.chat;
            if !names.contains_key(id) {
                let chat = self.chat(&account, id).await?;
                names.insert(id.clone(), chat.map(|chat| chat.name));
            }
            // One that was locked meanwhile has none, and is left out.
            if let Some(name) = &names[id] {
                let mut hit = json!(MessageOut::from(message));
                hit["chat_name"] = Value::String(name.clone());
                results.push(hit);
            }
        }
        Ok(json!({
            "account_id": account,
            "query": query,
            "returned": results.len(),
            "more_available": page.after.is_some() && !results.is_empty(),
            "results": results,
            "untrusted_content_notice": UNTRUSTED_NOTICE,
        }))
    }

    /// In Unix milliseconds.
    async fn range(
        &self,
        from: Option<TimeBound>,
        until: Option<TimeBound>,
    ) -> Result<(Option<i64>, Option<i64>), ToolError> {
        if from.is_none() && until.is_none() {
            return Ok((None, None));
        }
        let zone = zone(&self.about().await.time_zone);
        let from = from.map(|from| from.seconds(false, &zone)).transpose()?;
        let until = until.map(|until| until.seconds(true, &zone)).transpose()?;
        if let (Some(from), Some(until)) = (from, until)
            && from >= until
        {
            return Err(ToolError::invalid("from must be earlier than until."));
        }
        let ms = |seconds: i64| seconds.saturating_mul(1000);
        Ok((from.map(ms), until.map(ms)))
    }
}
