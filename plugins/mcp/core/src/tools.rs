//! The tools: who calls, which account it is about, and what a failure says.

use parlo_plugin_types::{Account, AccountState, Error, Folder, Sleep, code};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::answers::{link_label, shorten};
use crate::host::HostCall;
use crate::permissions::{Door, Permissions, Write};
use crate::phone::phone_of;
use crate::plugin::Core;
use crate::protocol::SERVER_NAME;
use crate::rpc::{Failure, INVALID_PARAMS};
use crate::tasks::Cancel;

const ALLOW_WRITE: &str = "allow-write";
const FOLDERS: &str = "folders";

/// How long an account may take to open: the archive is unlocked through the
/// keyring, and one from an older version waits for the phone.
const OPENING_MS: i64 = 45_000;
const LOOK_AGAIN_MS: u64 = 500;

/// Who asks, and for which accounts.
#[derive(Clone)]
pub(crate) struct Caller {
    door: Door,
    /// The account that answers when a tool names none; without it, the one on
    /// screen.
    account: Option<String>,
    /// The only accounts there are; none for all.
    only: Option<Vec<String>>,
    /// The delivery that waits for the answer. A send needs it, and ends with
    /// it.
    pub cause: String,
}

impl Caller {
    pub fn new(
        door: Door,
        account: Option<String>,
        only: Option<Vec<String>>,
        cause: String,
    ) -> Self {
        Self {
            door,
            account,
            only,
            cause,
        }
    }
}

/// A failure, in words for the agent that called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToolError {
    pub code: &'static str,
    pub message: String,
    /// The message it is about, when there is one already.
    pub message_id: Option<String>,
}

impl ToolError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            message_id: None,
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_params", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }

    /// Also the answer for a locked chat, so it must stay one wording.
    pub fn no_such_chat() -> Self {
        Self::not_found(
            "No such chat. Use whatsapp_list_chats to find the chat_id, or whatsapp_get_contact \
             to look a number up.",
        )
    }

    /// What Parlo refused, by its code alone: its own words are for a log.
    pub fn of(error: &Error) -> Self {
        match error.code.as_str() {
            code::UNAVAILABLE => Self::not_ready(),
            code::GONE | code::OUT_OF_SCOPE => Self::no_such_chat(),
            code => Self::new(
                "backend_error",
                format!("Parlo could not do this ({code})."),
            ),
        }
    }

    fn not_ready() -> Self {
        Self::new(
            "not_ready",
            "Parlo is still opening this account's archive. Try again in a moment.",
        )
    }
}

/// What a tool answers: an object, or the failure as one.
pub(crate) type Answer = Result<Value, ToolError>;

/// The result of a call, with the object as a text too, for older clients.
fn result(answer: Answer) -> Value {
    let failed = answer.is_err();
    let object = answer.unwrap_or_else(|error| {
        let mut object = json!({
            "success": false,
            "error": error.message,
            "error_code": error.code,
        });
        if let Some(id) = error.message_id {
            object["message_id"] = json!(id);
        }
        object
    });
    json!({
        "content": [{ "type": "text", "text": object.to_string() }],
        "structuredContent": object,
        "isError": failed,
    })
}

/// The parameters of a tool; the error is the whole result.
fn read<T: DeserializeOwned>(arguments: Map<String, Value>) -> Result<T, Value> {
    serde_json::from_value(Value::Object(arguments)).map_err(|error| {
        json!({
            "content": [{
                "type": "text",
                "text": format!("failed to deserialize parameters: {error}"),
            }],
            "isError": true,
        })
    })
}

/// Reads the arguments, and drops the work when nobody wants it any more.
macro_rules! run {
    ($cancel:ident, $arguments:ident, $work:expr) => {
        match read($arguments) {
            Ok(arguments) => match $cancel.unless($work(arguments)).await {
                Some(answer) => result(answer),
                None => Value::Null,
            },
            Err(wrong) => wrong,
        }
    };
}

impl Core {
    /// The result of a call, or a failure when there is no such tool. A
    /// cancelled call has none, and nobody looks at it.
    pub(crate) async fn call_tool(
        &self,
        name: &str,
        arguments: Map<String, Value>,
        caller: &Caller,
        cancel: &Cancel,
    ) -> Result<Value, Failure> {
        Ok(match name {
            "whatsapp_status" => cancel
                .unless(self.status(caller))
                .await
                .map_or(Value::Null, result),
            "whatsapp_list_chats" => {
                run!(cancel, arguments, |asked| self.list_chats(caller, asked))
            }
            "whatsapp_get_messages" => {
                run!(cancel, arguments, |asked| self.get_messages(caller, asked))
            }
            "whatsapp_search_messages" => run!(cancel, arguments, |asked| self
                .search_messages(caller, asked)),
            "whatsapp_get_contact" => {
                run!(cancel, arguments, |asked| self.get_contact(caller, asked))
            }
            "whatsapp_mark_read" => {
                run!(cancel, arguments, |asked| self.mark_read(caller, asked))
            }
            // A send is taken back, so it sees to the cancelling by itself.
            "whatsapp_send_message" => match read(arguments) {
                Ok(asked) => result(self.send_message(caller, asked, cancel).await),
                Err(wrong) => wrong,
            },
            "whatsapp_send_file" => match read(arguments) {
                Ok(asked) => result(self.send_file(caller, asked, cancel).await),
                Err(wrong) => wrong,
            },
            _ => return Err(Failure::new(INVALID_PARAMS, "tool not found")),
        })
    }

    async fn status(&self, caller: &Caller) -> Answer {
        let permissions = self.permissions(caller).await?;
        let mut accounts = Vec::new();
        for account in self.served(caller).await? {
            let chats = if account.open {
                self.chats(&account.account).await?.len()
            } else {
                0
            };
            let default = match &caller.account {
                Some(default) => *default == account.account,
                None => account.default,
            };
            accounts.push(json!({
                "account_id": account.account,
                "default": default,
                "link": link_label(account.state),
                "phone": account.id.as_deref().and_then(phone_of),
                "name": Some(&account.name).filter(|name| !name.is_empty()),
                "chat_count": chats,
            }));
        }
        Ok(json!({
            "server": SERVER_NAME,
            "version": self.about().await.version,
            "accounts": accounts,
            "permissions": {
                "read": true,
                "send_message": permissions.allows(Write::Message),
                "send_file": permissions.allows(Write::File),
                "mark_read": permissions.allows(Write::ReadMark),
            },
        }))
    }

    pub(crate) async fn permissions(&self, caller: &Caller) -> Result<Permissions, ToolError> {
        let env = self.about().await.env;
        let (mut allowed, mut folders) = (false, false);
        if caller.door == Door::Http {
            let setting = self.setting::<bool>(ALLOW_WRITE).await;
            allowed = setting
                .map_err(|error| ToolError::of(&error))?
                .unwrap_or(false);
            let setting = self.setting::<Vec<Folder>>(FOLDERS).await;
            let setting = setting.map_err(|error| ToolError::of(&error))?;
            folders = setting.is_some_and(|folders| !folders.is_empty());
        }
        Ok(Permissions::new(caller.door, &env, allowed, folders))
    }

    async fn served(&self, caller: &Caller) -> Result<Vec<Account>, ToolError> {
        let accounts = self.accounts().await;
        let mut accounts = accounts.map_err(|error| ToolError::of(&error))?;
        if let Some(only) = &caller.only {
            accounts.retain(|account| only.contains(&account.account));
        }
        Ok(accounts)
    }

    /// The account a tool is about, by the id it gave, if it gave one.
    pub(crate) async fn account(
        &self,
        caller: &Caller,
        asked: Option<&str>,
    ) -> Result<String, ToolError> {
        let accounts = self.served(caller).await?;
        let asked = asked.map(str::trim).filter(|id| !id.is_empty());
        let on_screen = || accounts.iter().find(|account| account.default);
        let id = asked
            .or(caller.account.as_deref())
            .or_else(|| on_screen().map(|account| account.account.as_str()))
            .unwrap_or_default();
        if accounts.iter().any(|account| account.account == id) {
            return Ok(id.to_owned());
        }
        let known: Vec<_> = accounts.iter().map(|a| a.account.as_str()).collect();
        Err(ToolError::invalid(format!(
            "Unknown account_id {id:?}. This server runs: {}.",
            known.join(", ")
        )))
    }

    /// Waits until the account can be read, or says why it cannot be.
    pub(crate) async fn ready(&self, caller: &Caller, id: &str) -> Result<(), ToolError> {
        let deadline = self.now() + OPENING_MS;
        loop {
            let accounts = self.served(caller).await?;
            let Some(account) = accounts.iter().find(|account| account.account == id) else {
                return Err(ToolError::not_ready());
            };
            let why = |reason: &str| {
                ToolError::new(
                    "backend_error",
                    format!("Parlo could not open this account: {reason}"),
                )
            };
            match account.state {
                AccountState::NeedsLinking | AccountState::LoggedOut => {
                    return Err(ToolError::new(
                        "not_linked",
                        "This account is not linked to a phone. Open the Parlo window, link the \
                         phone (Settings, Linked devices), close the window, and start the MCP \
                         server again.",
                    ));
                }
                AccountState::Failed | AccountState::Unsupported => {
                    return Err(why(&account.reason.as_deref().map_or_else(
                        || "This account cannot connect. Open the app to see why.".to_owned(),
                        |reason| shorten(reason, 200),
                    )));
                }
                _ if account.open => return Ok(()),
                _ if self.now() >= deadline => return Err(ToolError::not_ready()),
                _ => {}
            }
            let sleep = HostCall::Sleep(Sleep { ms: LOOK_AGAIN_MS });
            self.call::<Value>(sleep)
                .await
                .map_err(|error| ToolError::of(&error))?;
        }
    }
}
