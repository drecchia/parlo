//! Parlo (fork): this feature's interface strings.
//!
//! Upstream regenerates `assets/i18n/` on every release, so a fork's entries
//! there would conflict on every sync. The few words of this feature are
//! kept here instead: Brazilian Portuguese is translated, and any other
//! language, or a string missing here, falls back to the app's catalog, then
//! to English.

use std::borrow::Cow;

use crate::i18n::Locale;

/// The Brazilian Portuguese of each string, by its English source.
const PT_BR: &[(&str, &str)] = &[
    ("Send from", "Enviar de"),
    (
        "Sent from {account} as a new message, without the Forwarded label",
        "Enviada por {account} como mensagem nova, sem o selo Encaminhada",
    ),
    (
        "Can't be sent to another account: {kinds}",
        "Não dá para enviar a outra conta: {kinds}",
    ),
    (
        "Sent to {chat} from {account}",
        "Enviada a {chat} por {account}",
    ),
    (
        "Sent to {count} chats from {account}",
        "Enviada a {count} conversas por {account}",
    ),
    (
        "Not sent to {chat}: {error}",
        "Não enviada a {chat}: {error}",
    ),
    (
        "Nothing was forwarded: {kinds} can't be sent to another account",
        "Nada foi encaminhado: não dá para enviar {kinds} a outra conta",
    ),
    (
        "Nothing was forwarded: the file could not be downloaded ({error})",
        "Nada foi encaminhado: o arquivo não pôde ser baixado ({error})",
    ),
    (
        "Nothing was forwarded: these messages have nothing to send",
        "Nada foi encaminhado: estas mensagens não têm o que enviar",
    ),
    (
        "That account is no longer linked here",
        "Essa conta não está mais conectada aqui",
    ),
    ("polls", "enquetes"),
    ("stickers", "figurinhas"),
    ("view-once messages", "mensagens de visualização única"),
    ("live locations", "localizações em tempo real"),
    ("contact cards", "cartões de contato"),
    ("interactive messages", "mensagens interativas"),
    (
        "deleted messages, calls and other kinds without a copy",
        "mensagens apagadas, chamadas e outros tipos sem cópia",
    ),
    (
        "messages no longer on this device",
        "mensagens que não estão mais neste aparelho",
    ),
    ("Sending from {account}…", "Enviando por {account}…"),
    (
        "Messages not sent: {count} of {total}",
        "Mensagens não enviadas: {count} de {total}",
    ),
    ("the file is not downloaded", "o arquivo não foi baixado"),
];

/// Translates `source` from this feature's table, else the app's catalog.
pub fn gettext(locale: Locale, source: &'static str) -> Cow<'static, str> {
    if locale == Locale::PortugueseBrazil
        && let Some((_, text)) = PT_BR.iter().find(|(english, _)| *english == source)
    {
        return Cow::Borrowed(text);
    }
    crate::i18n::gettext(locale, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brazilian_portuguese_is_translated_and_others_fall_back() {
        assert_eq!(gettext(Locale::PortugueseBrazil, "Send from"), "Enviar de");
        assert_eq!(gettext(Locale::English, "Send from"), "Send from");
        // The app's own words still come from its catalog.
        assert_eq!(
            gettext(Locale::PortugueseBrazil, "Forward"),
            crate::i18n::gettext(Locale::PortugueseBrazil, "Forward")
        );
    }

    #[test]
    fn placeholders_survive_translation() {
        for (english, translated) in PT_BR {
            for part in english.split('{').skip(1) {
                let name = part.split('}').next().unwrap_or_default();
                assert!(
                    translated.contains(&format!("{{{name}}}")),
                    "{translated} lost {{{name}}}"
                );
            }
        }
    }
}
