//! Turns what an agent typed (a number or a chat id) into something Parlo
//! accepts. Whether a number is on WhatsApp is not known here.

use crate::tools::ToolError;

/// Shortest and longest digit strings E.164 allows for a number with its
/// country code.
const DIGITS: std::ops::RangeInclusive<usize> = 7..=15;

/// Who a tool call is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// A chat id exactly as the chat list shows it.
    Chat(String),
    /// A phone number as digits with the country code.
    Phone(String),
}

/// Digits of a phone number, or `None` when it cannot be one.
pub(crate) fn normalize_phone(input: &str) -> Option<String> {
    let input = input.trim();
    let input = input.strip_prefix('+').unwrap_or(input);
    if input.is_empty()
        || !input
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '-' | '(' | ')' | '.'))
    {
        return None;
    }
    let digits: String = input.chars().filter(char::is_ascii_digit).collect();
    // A leading zero is a national trunk prefix, not part of a number with a
    // country code.
    (DIGITS.contains(&digits.len()) && !digits.starts_with('0')).then_some(digits)
}

/// Servers a chat id may name.
const SERVERS: &[&str] = &["s.whatsapp.net", "g.us", "lid", "newsletter", "broadcast"];

/// Whether `id` has the shape of a chat id. A shape check only: the chat list
/// decides whether the chat exists.
fn looks_like_chat_id(id: &str) -> bool {
    let Some((user, server)) = id.split_once('@') else {
        return false;
    };
    !user.is_empty()
        && user.len() <= 64
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        && SERVERS.contains(&server)
}

/// Picks the one target a call names.
pub(crate) fn parse_target(
    chat_id: Option<&str>,
    phone: Option<&str>,
) -> Result<Target, ToolError> {
    let chat_id = chat_id.map(str::trim).filter(|value| !value.is_empty());
    let phone = phone.map(str::trim).filter(|value| !value.is_empty());
    match (chat_id, phone) {
        (None, None) => Err(ToolError::invalid("Give either chat_id or phone.")),
        (Some(_), Some(_)) => Err(ToolError::invalid("Give chat_id or phone, not both.")),
        (None, Some(phone)) => normalize_phone(phone).map(Target::Phone).ok_or_else(|| {
            ToolError::invalid(
                "The phone number must be digits with the country code, such as 5562999999999 \
                 (7 to 15 digits; spaces, dashes, and a leading + are ignored).",
            )
        }),
        (Some(id), None) if looks_like_chat_id(id) => Ok(Target::Chat(id.to_owned())),
        // A bare number where a chat id was expected: be helpful.
        (Some(id), None) => Some(id)
            .filter(|id| id.chars().all(|c| c.is_ascii_digit() || c == '+'))
            .and_then(normalize_phone)
            .map(Target::Phone)
            .ok_or_else(|| {
                ToolError::invalid(
                    "The chat_id must look like 5562999999999@s.whatsapp.net or \
                     1234567890@g.us, as whatsapp_list_chats returns it.",
                )
            }),
    }
}

/// The digits in the id of a person who is known by a number.
pub(crate) fn phone_of(id: &str) -> Option<&str> {
    let (user, server) = id.split_once('@')?;
    (server == "s.whatsapp.net" && user.chars().all(|c| c.is_ascii_digit())).then_some(user)
}

/// The id of whoever has this number.
pub(crate) fn direct_chat_id(digits: &str) -> String {
    format!("{digits}@s.whatsapp.net")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_reduced_to_digits() {
        for (input, digits) in [
            ("5562999999999", "5562999999999"),
            ("+55 (62) 99999-9999", "5562999999999"),
            ("  +1.415.555.0100 ", "14155550100"),
        ] {
            assert_eq!(normalize_phone(input).as_deref(), Some(digits), "{input}");
        }
    }

    #[test]
    fn things_that_are_not_numbers_are_refused() {
        for input in [
            "",
            "+",
            "123456",
            "1234567890123456",
            "0062999999999",
            "55 62 abc",
            "5562999999999@s.whatsapp.net",
            "5562999999999; rm -rf /",
        ] {
            assert_eq!(normalize_phone(input), None, "{input}");
        }
    }

    #[test]
    fn chat_ids_need_a_known_server() {
        for id in [
            "5562999999999@s.whatsapp.net",
            "120363025246125486@g.us",
            "1234567890123@lid",
            "x-1_2.3:4@s.whatsapp.net",
        ] {
            assert!(looks_like_chat_id(id), "{id}");
        }
        for id in [
            "",
            "@g.us",
            "5562@example.com",
            "no at sign",
            "a b@g.us",
            "../x@g.us",
        ] {
            assert!(!looks_like_chat_id(id), "{id}");
        }
    }
}
