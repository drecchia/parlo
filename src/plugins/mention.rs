//! The names plugins take in texts, `@name`, and where a text has one.

use super::types::{MentionItem, Mentions};

/// What may stand next to a name. `ada@tool.com` and `@tool_x` do not name
/// `tool`.
fn is_edge(character: char) -> bool {
    !(character.is_alphanumeric() || matches!(character, '_' | '-' | '@'))
}

/// The bytes of `name` at the start of `text`, in any case.
fn prefix(text: &str, name: &str) -> Option<usize> {
    let mut rest = text.char_indices();
    let mut end = 0;
    for wanted in name.chars() {
        let (at, found) = rest.next()?;
        if !found.to_lowercase().eq(wanted.to_lowercase()) {
            return None;
        }
        end = at + found.len_utf8();
    }
    Some(end)
}

/// Each `@` that may start a name, with what follows it.
fn starts(text: &str) -> impl Iterator<Item = &str> {
    let mut before = None;
    text.char_indices().filter_map(move |(at, character)| {
        let edge = before.is_none_or(is_edge);
        before = Some(character);
        (character == '@' && edge).then(|| &text[at + 1..])
    })
}

/// The first item the text names. Where two names fit, the longer one wins:
/// of `contacts`' messages too, so that a name they may not ask is not taken
/// for a shorter one.
pub fn find<'a>(text: &str, mentions: &'a Mentions, contacts: bool) -> Option<&'a MentionItem> {
    starts(text).find_map(|rest| {
        mentions
            .items
            .iter()
            .filter(|item| !contacts || item.contacts)
            .filter_map(|item| {
                let length = prefix(rest, &item.name)?;
                let ends = rest[length..].chars().next().is_none_or(is_edge);
                ends.then_some((length, item))
            })
            .max_by_key(|(length, _)| *length)
            .map(|(_, item)| item)
    })
}

/// Whether the text would name one, were there one of that name.
pub fn has_name(text: &str) -> bool {
    starts(text).any(|rest| {
        rest.chars()
            .next()
            .is_some_and(|next| !next.is_whitespace())
    })
}

/// Whether the text may come to name one: it does, or it ends in the first
/// letters of a name.
pub fn may_name(text: &str, mentions: &Mentions) -> bool {
    find(text, mentions, false).is_some()
        || starts(text).any(|rest| {
            !rest.is_empty()
                && mentions.items.iter().any(|item| {
                    let mut name = item.name.chars();
                    rest.chars().all(|typed| {
                        name.next()
                            .is_some_and(|wanted| typed.to_lowercase().eq(wanted.to_lowercase()))
                    })
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(names: &[&str]) -> Mentions {
        let items = names.iter().map(|name| MentionItem {
            id: (*name).to_owned(),
            name: (*name).to_owned(),
            contacts: *name != "Private",
        });
        Mentions {
            trigger: "@".into(),
            section: "Tools".into(),
            note: "".into(),
            items: items.collect(),
            line: "→ @{name}".into(),
        }
    }

    #[test]
    fn a_name_is_whole_and_the_longest_wins() {
        let mentions = named(&["Bot", "Bot two", "Private"]);
        let found = |text: &str| find(text, &mentions, false).map(|item| item.id.as_str());
        assert_eq!(found("ask @BOT, please"), Some("Bot"));
        assert_eq!(found("(@bot two)"), Some("Bot two"));
        for text in ["ada@bot.com", "@bots", "@bot_x", "@@bot", "@bot-1", "bot"] {
            assert_eq!(found(text), None, "{text}");
        }
        assert_eq!(found("@private x"), Some("Private"));
        assert!(find("@private x", &mentions, true).is_none());
    }

    #[test]
    fn a_name_that_is_not_known_yet_is_one_all_the_same() {
        assert!(has_name("ask @CRM") && has_name("(@é)"));
        assert!(!has_name("ada@crm.com") && !has_name("5 @ 3") && !has_name("@"));
    }

    #[test]
    fn the_first_letters_may_become_a_name() {
        let mentions = named(&["Bot two"]);
        for text in ["@b", "hi @bot t", "@bot two, is it?"] {
            assert!(may_name(text, &mentions), "{text}");
        }
        for text in ["@", "@x", "a@b", "@bot x"] {
            assert!(!may_name(text, &mentions), "{text}");
        }
    }
}
