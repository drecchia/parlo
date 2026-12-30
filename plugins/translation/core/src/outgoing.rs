//! What happens to text typed in a chat that translates automatically.
//! Ported from `src/app/translation.rs`; the composer, the quote, the edit,
//! the files and the checks before a send are the host's.

use parlo_plugin_types::{Hook, Verdict};

use super::window::{Outgoing, Status, sends_without_approval};
use super::{Answer, ChatLanguages, Settings, needs_model, ui};

/// Why a send is refused while the chat holds a text.
pub const HELD: &str =
    "Send or edit the translation waiting above first. Your text is back in the composer.";
/// Why nothing is sent once the chat no longer translates.
pub const TURNED_OFF: &str =
    "Automatic translation is off, so nothing was sent. Your text is back in the composer.";

/// Above the message box while it is on without the contact's language.
pub const NO_CONTACT: &str = "Automatic translation does not know the contact's language, so what you write goes out as written. Choose it in the chat's menu.";
/// The same as [`TURNED_OFF`], when the text could not go back.
pub const TURNED_OFF_BUSY: &str =
    "Automatic translation is off. Empty the message box to get your text back.";

/// Goes out as it was typed.
const AS_TYPED: Verdict = Verdict::Continue {
    text: None,
    mentions: None,
};

/// What follows a send.
#[derive(Clone, Debug, PartialEq)]
pub enum Gate {
    Answer(Verdict),
    /// To be translated: kept in the chat's record, then asked for.
    Ask(Outgoing),
}

/// What the user's click does with the text waiting to go out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Release {
    /// It goes on, with another text if there is one.
    Send {
        text: Option<String>,
        mentions: Option<Vec<String>>,
    },
    /// The chat no longer translates: what was typed goes back.
    GiveBack,
}

/// A chat's automatic translation, when translation is on and the chat uses
/// it, with our language filled in.
pub fn auto_translation(
    settings: &Settings,
    chat: Option<&ChatLanguages>,
    locale: &str,
) -> Option<ChatLanguages> {
    let mut languages = chat
        .filter(|languages| {
            settings.enabled && languages.on && !languages.contact.trim().is_empty()
        })?
        .clone();
    if languages.mine.trim().is_empty() {
        languages.mine = settings.mine(locale);
    }
    Some(languages)
}

/// Holds text typed in a chat that translates (`languages`) until its
/// translation is back, or lets it go untouched: elsewhere, and when it has
/// nothing to translate. While the chat already holds one (`held`), nothing
/// goes ahead of it, not even that. The same ticket coming again is not a
/// second text.
pub fn translate_outgoing(
    draft: Hook,
    languages: Option<&ChatLanguages>,
    held: Option<&Outgoing>,
) -> Gate {
    let mut serial = 1;
    if let Some(held) = held {
        if held.ticket != draft.ticket {
            return Gate::Answer(Verdict::Stop {
                reason: Some(HELD.into()),
            });
        }
        serial = held.serial + 1;
    }
    let Some(languages) = languages.filter(|_| needs_model(&draft.text)) else {
        return Gate::Answer(AS_TYPED);
    };
    Gate::Ask(Outgoing {
        ticket: draft.ticket,
        serial,
        original: draft.text.trim().to_owned(),
        mentions: draft.mentions,
        target: languages.contact.clone(),
        status: Status::Pending,
    })
}

/// What the hook answers once the translation settled; `None` while it is
/// under way.
pub fn verdict(outgoing: &Outgoing, preview: bool) -> Option<Verdict> {
    match &outgoing.status {
        Status::Pending => None,
        Status::Done(Answer::Text(text)) if sends_without_approval(&outgoing.status, preview) => {
            Some(Verdict::Continue {
                text: Some(text.clone()),
                mentions: Some(mentioned(text, &outgoing.mentions)),
            })
        }
        _ => Some(Verdict::Park {
            reason: ui::title(outgoing),
        }),
    }
}

/// The user sends the text waiting to go out, its translation or as typed.
/// Once the chat no longer translates, nothing is sent and the text goes
/// back. `None` when there is no translation to send.
pub fn send_outgoing(
    outgoing: &Outgoing,
    languages: Option<&ChatLanguages>,
    translated: bool,
) -> Option<Release> {
    let release = match (&outgoing.status, translated) {
        (Status::Done(Answer::Text(text)), true) => Release::Send {
            text: Some(text.clone()),
            mentions: Some(mentioned(text, &outgoing.mentions)),
        },
        (_, false) => Release::Send {
            text: None,
            mentions: None,
        },
        _ => return None,
    };
    Some(match languages {
        Some(_) => release,
        None => Release::GiveBack,
    })
}

/// Those of `mentions` that `text` still names: a model may drop one, and
/// nobody is told of a mention that is not in the text.
fn mentioned(text: &str, mentions: &[String]) -> Vec<String> {
    let names = |user: &str| {
        text.match_indices('@').any(|(at, _)| {
            !text[..at].ends_with(char::is_alphanumeric)
                && text[at + 1..]
                    .strip_prefix(user)
                    .is_some_and(|after| !after.starts_with(|next: char| next.is_ascii_digit()))
        })
    };
    mentions
        .iter()
        .filter(|id| {
            let user = id.split('@').next().unwrap_or_default();
            !user.is_empty() && names(user)
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RATE_LIMITED;
    use crate::i18n::tests::shown;
    use parlo_plugin_types::{ChatRef, SendKind, Stage};

    fn draft(ticket: &str, text: &str) -> Hook {
        Hook {
            stage: Stage::Transform,
            ticket: ticket.into(),
            chat: ChatRef {
                account: "1".into(),
                chat: "c".into(),
            },
            kind: SendKind::Text,
            text: text.into(),
            mentions: Vec::new(),
            accepted: Vec::new(),
        }
    }

    fn languages() -> ChatLanguages {
        ChatLanguages {
            on: true,
            contact: "English".into(),
            mine: "Portuguese".into(),
        }
    }

    fn held(text: &str) -> Outgoing {
        match translate_outgoing(draft("t1", text), Some(&languages()), None) {
            Gate::Ask(outgoing) => outgoing,
            other => panic!("not held: {other:?}"),
        }
    }

    fn settled(text: &str, result: Result<Answer, String>) -> Outgoing {
        let mut outgoing = held(text);
        assert!(outgoing.settle("t1", 1, result));
        outgoing
    }

    fn hello() -> Result<Answer, String> {
        Ok(Answer::Text("hello".into()))
    }

    fn sent(text: &str) -> Verdict {
        Verdict::Continue {
            text: Some(text.into()),
            mentions: Some(Vec::new()),
        }
    }

    #[test]
    fn a_chat_translates_only_while_all_of_it_is_on() {
        let mut settings = Settings {
            enabled: true,
            ..Settings::default()
        };
        let auto = |settings: &Settings, chat: &ChatLanguages| {
            auto_translation(settings, Some(chat), "pt-BR")
        };
        assert_eq!(auto(&settings, &languages()), Some(languages()));
        assert_eq!(auto_translation(&settings, None, "pt-BR"), None);
        let mut chat = languages();
        chat.on = false;
        assert_eq!(auto(&settings, &chat), None);
        chat.on = true;
        chat.contact = "  ".into();
        assert_eq!(auto(&settings, &chat), None);
        // Our language: the chat's, else the one in Settings, else the
        // interface's.
        chat = languages();
        chat.mine = " ".into();
        let mine = |settings: &Settings, chat| auto(settings, chat).map(|chat| chat.mine);
        assert_eq!(
            mine(&settings, &chat).as_deref(),
            Some("Portuguese (Brazil)")
        );
        settings.my_language = "Italian".into();
        assert_eq!(mine(&settings, &chat).as_deref(), Some("Italian"));
        settings.enabled = false;
        assert_eq!(auto(&settings, &languages()), None);
    }

    #[test]
    fn text_goes_as_typed_elsewhere_and_with_nothing_to_translate() {
        let on = languages();
        for (text, languages) in [
            ("olá", None),
            ("👍", Some(&on)),
            ("https://example.com/página", Some(&on)),
            ("@15550001111 42", Some(&on)),
            // Files without a caption.
            ("", Some(&on)),
        ] {
            assert_eq!(
                translate_outgoing(draft("t1", text), languages, None),
                Gate::Answer(Verdict::Continue {
                    text: None,
                    mentions: None
                }),
                "{text:?}"
            );
        }
        let outgoing = held(" olá \n");
        assert_eq!(outgoing.original, "olá");
        assert_eq!(outgoing.target, "English");
        assert_eq!(verdict(&outgoing, false), None);
    }

    #[test]
    fn a_send_while_one_waits_is_refused_and_given_back() {
        let first = held("olá");
        // Nothing goes ahead of it, with something to translate or not, nor
        // once the chat was turned off.
        for (text, languages) in [
            ("tudo bem?", Some(languages())),
            ("👍", Some(languages())),
            ("tudo bem?", None),
        ] {
            let Gate::Answer(Verdict::Stop {
                reason: Some(reason),
            }) = translate_outgoing(draft("t2", text), languages.as_ref(), Some(&first))
            else {
                panic!("not refused: {text:?}")
            };
            assert!(shown(&reason).starts_with("Primeiro envie ou edite"));
        }
    }

    #[test]
    fn a_ticket_that_comes_again_is_translated_again_not_refused() {
        let first = held("olá");
        let Gate::Ask(mut again) =
            translate_outgoing(draft("t1", "olá"), Some(&languages()), Some(&first))
        else {
            panic!("refused itself")
        };
        // The first delivery's answer, late.
        assert!(!again.settle("t1", first.serial, hello()));
    }

    #[test]
    fn only_a_translation_with_the_preview_off_goes_out_without_a_click() {
        for (result, reason) in [
            (
                Err("HTTP 500".to_owned()),
                "A tradução falhou, nada foi enviado",
            ),
            (
                Err(RATE_LIMITED.to_owned()),
                "A tradução falhou, nada foi enviado",
            ),
            (Ok(Answer::Same), "Já está em English, ainda não enviado"),
            (hello(), "Tradução para English, ainda não enviada"),
        ] {
            let outgoing = settled("olá", result.clone());
            for preview in [true, false] {
                match verdict(&outgoing, preview) {
                    Some(Verdict::Park { reason: said }) => assert_eq!(shown(&said), reason),
                    said => {
                        assert!(!preview && result == hello(), "{preview} {result:?}");
                        assert_eq!(said, Some(sent("hello")));
                    }
                }
            }
            assert_eq!(
                matches!(verdict(&outgoing, false), Some(Verdict::Park { .. })),
                result != hello()
            );
        }
    }

    #[test]
    fn the_user_sends_the_translation_or_what_was_typed() {
        let on = languages();
        let outgoing = settled("olá", hello());
        assert_eq!(
            send_outgoing(&outgoing, Some(&on), true),
            Some(Release::Send {
                text: Some("hello".into()),
                mentions: Some(Vec::new()),
            })
        );
        // As typed, whatever became of the translation.
        for outgoing in [
            held("olá"),
            outgoing,
            settled("olá", Ok(Answer::Same)),
            settled("olá", Err("down".into())),
        ] {
            assert_eq!(
                send_outgoing(&outgoing, Some(&on), false),
                Some(Release::Send {
                    text: None,
                    mentions: None,
                })
            );
        }
        // An old button, pressed when there is no translation.
        assert_eq!(send_outgoing(&held("olá"), Some(&on), true), None);
    }

    #[test]
    fn nothing_is_sent_once_the_chat_stops_translating() {
        let outgoing = settled("olá", hello());
        for translated in [true, false] {
            assert_eq!(
                send_outgoing(&outgoing, None, translated),
                Some(Release::GiveBack)
            );
        }
    }

    #[test]
    fn only_the_people_still_named_are_mentioned() {
        let ids = ["1555@s.whatsapp.net", "77@lid", "@broken"].map(str::to_owned);
        let kept = |text: &str| mentioned(text, &ids);
        assert_eq!(kept("hi @77, ask @1555"), ids[..2]);
        assert_eq!(kept("hi @1555!"), ids[..1]);
        // Another number, and an address.
        assert!(kept("@15559 a@77 @ 77").is_empty());
        assert!(kept("hi").is_empty());
    }
}
