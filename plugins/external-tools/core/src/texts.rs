//! The sentences the plugin shows, as the branch words them. A failure names
//! the tool, an HTTP status or Orca's own reason, and nothing of what was
//! sent, where to, or what came back.

use parlo_plugin_types::{Error, Label, code};

pub const WEBHOOK_ADDRESS: &str =
    "A webhook must use HTTPS, or HTTP on this computer or your local network";
pub const KEYRING: &str = "Could not read the OS keyring. Unlock it and try again.";
pub const BOT_NAME: &str = "An Orca bot name has only letters, digits, - and _";
pub const NOT_LOADED: &str = "The messages are not loaded";
pub const NO_COPY: &str = "This Parlo cannot give a tool what messages say yet. Update Parlo.";
pub const NO_ANSWER: &str = "No answer";
pub const NO_ORCA: &str = "Orca was not found on this computer";
pub const ORCA_NOT_ALLOWED: &str =
    "Parlo may not run Orca. Allow its program on this plugin's page in Settings.";
/// The message box's warning for two tools in one text.
pub const SEVERAL_TOOLS: &str = "Mention only one tool per question";
/// The message box's warning for a mention with nothing to ask.
pub const NO_QUESTION: &str = "Write the question for the tool after its name";
/// Why an automatic reply did not go.
pub const READ_ONLY: &str = "This conversation is read-only";
pub const QUOTED_GONE: &str = "The message it answers is no longer available";
pub const OFFLINE: &str = "Parlo was offline";
pub const BLOCKED: &str = "This contact is blocked";
pub const TOO_MANY: &str = "Plugins reached their limit of messages";
/// The answer was there, and no reply goes late.
pub const CLOSED_UNSENT: &str = "Parlo closed before the reply went.";
pub const REMOVED: &str = "This tool is no longer in Settings";
pub const NOT_SENT: &str = "The reply could not be sent";
/// The tool may have been asked, and is not asked again.
pub const CLOSED: &str = "Parlo closed before the answer came.";
pub const CLOSED_IN_TIME: &str = "No answer: Parlo closed before it came";
/// The mark of a chat that may ask tools.
pub const ALLOWED_HINT: &str =
    "Mentions to External tools are allowed: people here can make a tool answer in your name";
pub const COPIED: &str = "Copied";
pub const BOX_IN_USE: &str = "The message box already has text.";

fn of_tool(key: &str, tool: &str) -> Label {
    Label::with(key, [("tool", tool.into())])
}

/// Any failure to reach a webhook.
pub fn unreachable(tool: &str) -> Label {
    of_tool("{tool} could not be reached", tool)
}

pub fn http_status(tool: &str, status: u16) -> Label {
    Label::with(
        "{tool} answered with HTTP {status}",
        [("tool", tool.into()), ("status", status.to_string().into())],
    )
}

pub fn long_answer(tool: &str) -> Label {
    of_tool("{tool}'s answer is too long", tool)
}

pub fn large_media(tool: &str) -> Label {
    of_tool("The selected media is too large for {tool}", tool)
}

pub fn no_media(tool: &str) -> Label {
    of_tool("Could not download the media for {tool}", tool)
}

pub fn unread_media(tool: &str) -> Label {
    of_tool("Could not read the media for {tool}", tool)
}

pub fn no_chat_named(tool: &str) -> Label {
    of_tool(
        "Orca did not say which chat {tool} answers in. Its answer is in Orca.",
        tool,
    )
}

pub fn late(tool: &str) -> Label {
    of_tool(
        "{tool} did not answer in time. Its answer is in Orca.",
        tool,
    )
}

/// The bot's chat ended in an error, with Orca's words for it.
pub fn bot_stopped(tool: &str, reason: Option<&str>) -> Label {
    match reason {
        Some(reason) => Label::with(
            "{tool} stopped. Ask again to start a new conversation with the bot. Orca's reason: {reason}",
            [("tool", tool.into()), ("reason", reason.into())],
        ),
        None => of_tool(
            "{tool} stopped. Ask again to start a new conversation with the bot.",
            tool,
        ),
    }
}

pub fn orca_slow(tool: &str) -> Label {
    of_tool("Orca did not respond in time for {tool}", tool)
}

pub fn orca_refused(tool: &str, reason: Option<&str>) -> Label {
    match reason {
        Some(reason) => Label::with(
            "Orca refused the message for {tool}: {reason}",
            [("tool", tool.into()), ("reason", reason.into())],
        ),
        None => of_tool("Orca refused the message for {tool}", tool),
    }
}

pub fn downloading(tool: &str) -> Label {
    of_tool("Downloading media for {tool}…", tool)
}

pub fn sending(tool: &str) -> Label {
    of_tool("Sending to {tool}…", tool)
}

pub fn sent(tool: &str) -> Label {
    of_tool("Sent to {tool}", tool)
}

pub fn drafted(tool: &str) -> Label {
    of_tool("{tool} answered. The answer is in the message box.", tool)
}

pub fn answered_in(tool: &str, chat: &str) -> Label {
    Label::with(
        "@{tool} answered in {chat}",
        [("tool", tool.into()), ("chat", chat.into())],
    )
}

/// The toast after a chat's people may, or may no longer, ask a tool.
pub fn tool_switched(chat: &str, tool: &str, on: bool) -> Label {
    let key = if on {
        "{chat} can now ask {tool} by mention"
    } else {
        "{chat} can no longer ask {tool}"
    };
    Label::with(key, [("chat", chat.into()), ("tool", tool.into())])
}

pub fn chat_cleared(chat: &str) -> Label {
    Label::with(
        "{chat} can no longer ask External tools",
        [("chat", chat.into())],
    )
}

/// The mark under a message a tool sent by itself.
pub fn auto_sent(tool: &str) -> Label {
    of_tool("Sent automatically by @{tool}", tool)
}

/// Why an automatic reply did not go, in Parlo's own words when it gave some.
pub fn not_sent(error: Option<&Error>) -> Label {
    let Some(error) = error else {
        return NOT_SENT.into();
    };
    match error.code.as_str() {
        code::READ_ONLY => READ_ONLY,
        code::QUOTE_GONE | code::GONE => QUOTED_GONE,
        code::OFFLINE => OFFLINE,
        code::BLOCKED => BLOCKED,
        code::RATE_LIMITED => TOO_MANY,
        _ => {
            let words = error
                .detail
                .as_ref()
                .and_then(|detail| detail.get("reason"));
            let words = words.and_then(|words| serde_json::from_value(words.clone()).ok());
            return words.unwrap_or_else(|| NOT_SENT.into());
        }
    }
    .into()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use parlo_plugin_types::Arg;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn fill(label: &Label, look_up: &impl Fn(&str) -> String) -> String {
        let (key, args) = match label {
            Label::Verbatim { verbatim } => return verbatim.clone(),
            Label::Text(text) => return look_up(text),
            Label::Key { key, args } => (key, args),
        };
        args.iter().fold(look_up(key), |text, (name, value)| {
            let part = format!("{{{name}}}");
            assert!(text.contains(&part), "{key:?} lost {part}");
            let value = match value {
                Arg::Text(value) => value.clone(),
                Arg::Label(value) => fill(value, look_up),
                Arg::Moment { .. } => panic!("no moments here"),
            };
            text.replace(&part, &value)
        })
    }

    /// The label in English.
    pub(crate) fn said(label: &Label) -> String {
        fill(label, &str::to_owned)
    }

    /// The label in Brazilian Portuguese; a text without a translation panics.
    pub(crate) fn dito(label: &Label) -> String {
        let catalog: BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../i18n/pt-BR.json")).expect("a flat catalog");
        fill(label, &|text| {
            let translated = catalog.get(text).cloned();
            translated.unwrap_or_else(|| panic!("not translated: {text:?}"))
        })
    }

    #[test]
    fn every_sentence_reads_in_portuguese() {
        for label in [
            WEBHOOK_ADDRESS.into(),
            KEYRING.into(),
            BOT_NAME.into(),
            NOT_LOADED.into(),
            NO_COPY.into(),
            NO_ANSWER.into(),
            NO_ORCA.into(),
            ORCA_NOT_ALLOWED.into(),
            SEVERAL_TOOLS.into(),
            NO_QUESTION.into(),
            READ_ONLY.into(),
            QUOTED_GONE.into(),
            OFFLINE.into(),
            BLOCKED.into(),
            TOO_MANY.into(),
            NOT_SENT.into(),
            CLOSED.into(),
            CLOSED_IN_TIME.into(),
            ALLOWED_HINT.into(),
            COPIED.into(),
            BOX_IN_USE.into(),
            unreachable("Bot"),
            http_status("Bot", 500),
            long_answer("Bot"),
            large_media("Bot"),
            no_media("Bot"),
            unread_media("Bot"),
            CLOSED_UNSENT.into(),
            REMOVED.into(),
            no_chat_named("Bot"),
            late("Bot"),
            orca_slow("Bot"),
            bot_stopped("Bot", None),
            bot_stopped("Bot", Some("code")),
            orca_refused("Bot", None),
            orca_refused("Bot", Some("code")),
            downloading("Bot"),
            sending("Bot"),
            sent("Bot"),
            drafted("Bot"),
            answered_in("Bot", "Ada"),
            tool_switched("Ada", "Bot", true),
            tool_switched("Ada", "Bot", false),
            chat_cleared("Ada"),
            auto_sent("Bot"),
        ] {
            assert_ne!(dito(&label), said(&label));
        }
        assert_eq!(dito(&http_status("Bot", 500)), "Bot respondeu com HTTP 500");
    }

    #[test]
    fn a_reply_that_did_not_go_says_why_in_the_words_there_are() {
        let error = |code: &str| Error::new(code, "technical words");
        assert_eq!(not_sent(Some(&error(code::OFFLINE))), OFFLINE.into());
        assert_eq!(not_sent(Some(&error(code::READ_ONLY))), READ_ONLY.into());
        assert_eq!(not_sent(Some(&error(code::QUOTE_GONE))), QUOTED_GONE.into());
        let mut refused = error(code::REFUSED);
        assert_eq!(not_sent(Some(&refused)), NOT_SENT.into());
        refused.detail = Some(json!({"reason": "WhatsApp said no"}));
        assert_eq!(not_sent(Some(&refused)), "WhatsApp said no".into());
        assert_eq!(not_sent(None), NOT_SENT.into());
    }
}
