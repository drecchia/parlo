//! `whatsapp_send_message` and `whatsapp_send_file`.
//!
//! The agent waits for the answer, so the host sends without preparing, but
//! keeps the account's intervals and limits. A message whose turn does not come
//! in time is taken back: the agent must never be told that nothing was sent
//! and have it leave later.

use parlo_plugin_types::{
    BlockedBy, ChatRef, Error, IfParked, OpenFile, OpenedFile, Part, PartContent, PartState,
    PartStatus, SendRequest, SendStatus, SendTicket, Withdrawn, code,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::host::HostCall;
use crate::permissions::{FILE_ROOTS, Write};
use crate::phone::{Target, parse_target, phone_of};
use crate::plugin::{Core, unguessable};
use crate::tasks::Cancel;
use crate::tools::{Answer, Caller, ToolError};

/// How long a tool waits for WhatsApp to take the message.
const WAIT_MS: i64 = 45_000;

/// In characters. WhatsApp stops near 65,000; an agent that sends more than
/// this is almost certainly a mistake.
const LONGEST_TEXT: usize = 16_000;

/// In bytes.
const LARGEST_FILE: u64 = 64 << 20;

const NO_CHAT: &str = "No chat has this id. Use whatsapp_list_chats to find it.";
const NO_NUMBER: &str = "This number is not on WhatsApp";

#[derive(Deserialize)]
pub(crate) struct MessageAsked {
    account_id: Option<String>,
    chat_id: Option<String>,
    phone: Option<String>,
    text: String,
    reply_to: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct FileAsked {
    account_id: Option<String>,
    chat_id: Option<String>,
    phone: Option<String>,
    path: String,
    caption: Option<String>,
}

struct Destination {
    chat: ChatRef,
    /// What is said when it does not exist. A chat that gets locked before the
    /// message leaves has to sound the same, so this follows from what the
    /// client asked for and not from what was found.
    nobody: &'static str,
}

impl Core {
    pub(crate) async fn send_message(
        &self,
        caller: &Caller,
        asked: MessageAsked,
        cancel: &Cancel,
    ) -> Answer {
        self.permissions(caller).await?.check(Write::Message)?;
        let account = self.account(caller, asked.account_id.as_deref()).await?;
        let target = parse_target(asked.chat_id.as_deref(), asked.phone.as_deref())?;
        if asked.text.trim().is_empty() {
            return Err(ToolError::invalid("text must not be empty."));
        }
        check_length("text", &asked.text)?;
        let reply_to = asked.reply_to.map(|id| id.trim().to_owned());
        let reply_to = reply_to.filter(|id| !id.is_empty());
        let part = PartContent::Text { text: asked.text };
        self.ready(caller, &account).await?;
        let to = self.destination(account, target).await?;
        self.send(caller, to, part, reply_to, cancel).await
    }

    pub(crate) async fn send_file(
        &self,
        caller: &Caller,
        asked: FileAsked,
        cancel: &Cancel,
    ) -> Answer {
        self.permissions(caller).await?.check(Write::File)?;
        let account = self.account(caller, asked.account_id.as_deref()).await?;
        let target = parse_target(asked.chat_id.as_deref(), asked.phone.as_deref())?;
        let file = self.file(&asked.path).await?;
        let caption = asked.caption.map(|caption| caption.trim().to_owned());
        let caption = caption.filter(|caption| !caption.is_empty());
        check_length("caption", caption.as_deref().unwrap_or_default())?;
        self.ready(caller, &account).await?;
        let to = self.destination(account, target).await?;
        self.send(caller, to, part_of(file, caption), None, cancel)
            .await
    }

    /// Parlo opens nothing outside the folders the user picked, nor its own
    /// files or those that hold keys.
    async fn file(&self, path: &str) -> Result<OpenedFile, ToolError> {
        const GONE: &str = "The file does not exist or cannot be read.";
        const LARGE: &str = "The file is larger than the 64 MiB this server sends.";
        let path = path.trim();
        if path.is_empty() {
            return Err(ToolError::invalid(GONE));
        }
        let open = HostCall::FilesOpen(OpenFile {
            root: None,
            path: path.to_owned(),
        });
        let file: OpenedFile = self.call(open).await.map_err(|error| {
            ToolError::invalid(match error.code.as_str() {
                code::NOT_A_FILE => "The path is not a regular file.".to_owned(),
                code::OUT_OF_SCOPE => format!(
                    "The file is outside the folders this server may send from ({FILE_ROOTS})."
                ),
                code::TOO_LARGE => LARGE.to_owned(),
                _ => GONE.to_owned(),
            })
        })?;
        match file.size {
            0 => Err(ToolError::invalid("The file is empty.")),
            size if size > LARGEST_FILE => Err(ToolError::invalid(LARGE)),
            _ => Ok(file),
        }
    }

    /// Where a message goes. A person nobody wrote to yet has no chat; Parlo
    /// asks WhatsApp about the number before it sends.
    async fn destination(&self, account: String, target: Target) -> Result<Destination, ToolError> {
        let nobody = match &target {
            Target::Chat(id) if phone_of(id).is_none() => NO_CHAT,
            _ => NO_NUMBER,
        };
        let chat = match target {
            Target::Phone(digits) => self.chat_of(&account, &digits).await?,
            Target::Chat(id) => match (self.chat(&account, &id).await?, phone_of(&id)) {
                (Some(chat), _) => chat.chat.chat,
                (None, Some(digits)) => self.chat_of(&account, digits).await?,
                (None, None) => return Err(ToolError::not_found(nobody)),
            },
        };
        let chat = ChatRef { account, chat };
        Ok(Destination { chat, nobody })
    }

    async fn send(
        &self,
        caller: &Caller,
        to: Destination,
        part: PartContent,
        reply_to: Option<String>,
        cancel: &Cancel,
    ) -> Answer {
        if cancel.asked() {
            return Err(cancelled());
        }
        let Destination { chat, nobody } = to;
        let account = chat.account.clone();
        let request = SendRequest {
            // The delivery that waits is told apart by its id for this launch
            // alone, and a token is remembered for longer.
            cause: Some(caller.cause.clone()),
            reply_to,
            if_parked: IfParked::Fail,
            ..SendRequest::new(chat, unguessable(), vec![Part::from(part)])
        };
        let deadline = self.now() + WAIT_MS;
        // Not dropped when it is cancelled: what is on its way to the host has
        // to be there before it can be taken back.
        let mut ticket: SendTicket = self
            .call(HostCall::OutboxSend(request))
            .await
            .map_err(|error| refused(&error, None, nobody))?;
        loop {
            if let Some(ended) = ended(&ticket, nobody) {
                return ended;
            }
            let left = deadline - self.now();
            if left <= 0 {
                break;
            }
            let status = HostCall::OutboxStatus(SendStatus {
                wait_ms: u64::try_from(left).ok(),
                ..SendStatus::of_ticket(&account, &ticket.ticket)
            });
            match cancel.unless(self.call(status)).await {
                Some(Ok(newer)) => ticket = newer,
                Some(Err(error)) => return Err(lost(&error, nobody)),
                None => break,
            }
        }
        if state(&ticket) != PartState::Waiting {
            return Ok(sent(&ticket, "pending"));
        }
        let withdraw = HostCall::OutboxWithdraw(SendStatus::of_ticket(&account, &ticket.ticket));
        let Withdrawn { withdrawn, ticket } = self
            .call(withdraw)
            .await
            .map_err(|error| lost(&error, nobody))?;
        if withdrawn {
            return Err(if cancel.asked() {
                cancelled()
            } else {
                taken_back(&ticket, self.now())
            });
        }
        // It left in the last moment.
        ended(&ticket, nobody).unwrap_or_else(|| Ok(sent(&ticket, "pending")))
    }
}

fn check_length(what: &str, text: &str) -> Result<(), ToolError> {
    if text.chars().count() > LONGEST_TEXT {
        return Err(ToolError::invalid(format!(
            "{what} is longer than {LONGEST_TEXT} characters."
        )));
    }
    Ok(())
}

/// As dropping the file on the message box would send it. What WhatsApp does
/// not take as that kind, Parlo sends as a document.
fn part_of(file: OpenedFile, caption: Option<String>) -> PartContent {
    let kind = file.mime.split('/').next().unwrap_or_default();
    let mime = Some(file.mime.clone());
    match (kind, caption) {
        ("image", caption) => PartContent::Image {
            blob: file.blob,
            mime,
            caption,
        },
        ("video", caption) => PartContent::Video {
            blob: file.blob,
            mime,
            caption,
            gif: false,
        },
        // A sound has no caption, and the text must not get lost.
        ("audio", None) => PartContent::Audio {
            blob: file.blob,
            mime,
            name: Some(file.name),
            voice: false,
            seconds: None,
            waveform: Vec::new(),
        },
        (_, caption) => PartContent::Document {
            blob: file.blob,
            name: file.name,
            mime,
            caption,
        },
    }
}

/// The only part of the ticket.
fn part(ticket: &SendTicket) -> Option<&PartStatus> {
    ticket.parts.first()
}

/// Without a part nothing is known, so nothing may be promised.
fn state(ticket: &SendTicket) -> PartState {
    part(ticket).map_or(PartState::Unknown, |part| part.state)
}

fn message_id(ticket: &SendTicket) -> Option<String> {
    Some(part(ticket)?.message.as_ref()?.id.clone())
}

fn sent(ticket: &SendTicket, status: &str) -> Value {
    json!({
        "success": true,
        "account_id": ticket.chat.account,
        "chat_id": ticket.chat.chat,
        "message_id": message_id(ticket),
        "status": status,
        "error": null,
    })
}

/// None while it may still change.
fn ended(ticket: &SendTicket, nobody: &str) -> Option<Answer> {
    match state(ticket) {
        PartState::Waiting | PartState::Sending => None,
        PartState::Sent => Some(Ok(sent(ticket, "sent"))),
        // It may have arrived: to call this a failure would have it sent again.
        PartState::Unknown => Some(Ok(sent(ticket, "pending"))),
        PartState::Failed => {
            let error = part(ticket).and_then(|part| part.error.clone());
            let error = error.unwrap_or_else(|| Error::new(code::FAILED, ""));
            Some(Err(refused(&error, message_id(ticket), nobody)))
        }
        PartState::Cancelled => Some(Err(cancelled())),
    }
}

fn cancelled() -> ToolError {
    ToolError::new("cancelled", "The send was cancelled. Nothing was sent.")
}

/// Parlo does not say how a message stands.
fn lost(error: &Error, nobody: &str) -> ToolError {
    if is_nowhere(error) {
        return ToolError::not_found(nobody);
    }
    ToolError::new(
        "timeout",
        "Parlo did not say in time whether the message was sent. Look for it with \
         whatsapp_get_messages before sending it again.",
    )
}

/// Whether nothing may be written there: there is no such chat, or the plugin
/// may not see it, also when it was locked just now.
fn is_nowhere(error: &Error) -> bool {
    [code::OUT_OF_SCOPE, code::NOT_ON_WHATSAPP].contains(&error.code.as_str())
}

/// Why a message surely did not leave.
fn refused(error: &Error, message_id: Option<String>, nobody: &str) -> ToolError {
    if is_nowhere(error) {
        // Without the message's id: a chat that does not exist has none.
        return ToolError::not_found(nobody);
    }
    let (code, message) = match error.code.as_str() {
        code::OFFLINE => (
            "offline",
            "Parlo is not connected to WhatsApp right now. Nothing was sent.",
        ),
        code::QUOTE_GONE => (
            "not_found",
            "The message in reply_to is not stored here or cannot be quoted. Nothing was sent.",
        ),
        code::BLOCKED => ("blocked", "This contact is blocked. Nothing was sent."),
        code::READ_ONLY => ("backend_error", "This conversation is read-only in Parlo"),
        code::HELD => (
            "held",
            "A check the user has in Parlo stopped the message, and only the user can let it \
             through. Nothing was sent.",
        ),
        code::RATE_LIMITED => (
            "rate_limited",
            "The user's limits for messages sent by plugins are reached. Nothing was sent. Try \
             again later.",
        ),
        code::CANCELLED => return cancelled(),
        _ if message_id.is_some() => (
            "send_failed",
            "WhatsApp did not accept the message. It stays in the chat marked as failed.",
        ),
        _ => (
            "send_failed",
            "Parlo could not send the message. Nothing was sent.",
        ),
    };
    ToolError {
        message_id,
        ..ToolError::new(code, message)
    }
}

/// Its turn did not come in time.
fn taken_back(ticket: &SendTicket, now: i64) -> ToolError {
    let pace = ticket.pace.as_ref();
    let why = match pace.and_then(|pace| pace.blocked_by) {
        Some(BlockedBy::AccountInterval | BlockedBy::ChatInterval) => {
            "it came too soon after another message"
        }
        Some(BlockedBy::QuotaMinute | BlockedBy::QuotaHour | BlockedBy::QuotaDay) => {
            "the account reached the number of messages it may send for now"
        }
        Some(BlockedBy::QuietWindow | BlockedBy::Sleep) => {
            "it is outside the hours in which this account sends"
        }
        Some(BlockedBy::Offline) => "Parlo is not connected to WhatsApp",
        Some(BlockedBy::RateRefused) => {
            "WhatsApp refused messages for their rate, and the user has to resume sending in Parlo"
        }
        Some(BlockedBy::Paused) => "the user paused what plugins send",
        Some(BlockedBy::PluginCap | BlockedBy::ColdChats) => {
            "the user's limits for messages sent by plugins are reached"
        }
        _ => "Parlo did not get to it",
    };
    let wait = pace
        .and_then(|pace| pace.send_at)
        .map(|at| at.saturating_sub(now))
        .filter(|wait| *wait > 0);
    let again = match wait {
        Some(wait) => format!("in {} seconds", (wait + 999) / 1000),
        None => "later".to_owned(),
    };
    ToolError::new(
        "timeout",
        format!(
            "The message was not sent within {} seconds, because {why}. It was taken back, so \
             nothing was sent. Try again {again}.",
            WAIT_MS / 1000
        ),
    )
}
