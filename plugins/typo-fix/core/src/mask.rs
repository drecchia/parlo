//! What the model neither reads nor touches: links, addresses, numbers, codes,
//! mentions, emoticons, quoted text and code. A mark stands for each in what
//! is sent, and each is put back from here, never from the answer.

const OPEN: char = '⟦';
const CLOSE: char = '⟧';

/// What opens and closes a stretch that is somebody else's words,
/// or code.
const PAIRS: [(char, char); 4] = [('`', '`'), ('“', '”'), ('„', '“'), ('«', '»')];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Masked {
    pub text: String,
    hidden: Vec<String>,
}

impl Masked {
    pub fn new(text: &str) -> Self {
        let mut masked = Self {
            text: String::with_capacity(text.len()),
            hidden: Vec::new(),
        };
        let mut rest = text;
        let mut before = '\n';
        while let Some(next) = rest.chars().next() {
            let length = private(rest, before);
            if length == 0 {
                masked.text.push(next);
                rest = &rest[next.len_utf8()..];
            } else {
                masked.hidden.push(rest[..length].to_owned());
                let mark = format!("{OPEN}{}{CLOSE}", masked.hidden.len());
                masked.text.push_str(&mark);
                rest = &rest[length..];
            }
            // Of the text itself, whether hidden or not.
            before = text[..text.len() - rest.len()]
                .chars()
                .next_back()
                .unwrap_or('\n');
        }
        masked
    }

    /// What `mark` stands for.
    pub fn behind(&self, mark: &str) -> Option<&str> {
        let number = mark.strip_prefix(OPEN)?.strip_suffix(CLOSE)?;
        let at = number.parse::<usize>().ok()?.checked_sub(1)?;
        self.hidden.get(at).map(String::as_str)
    }
}

/// The bytes of the mark `text` starts with, 0 without one.
pub fn mark(text: &str) -> usize {
    text.strip_prefix(OPEN)
        .and_then(|rest| rest.split_once(CLOSE))
        .filter(|(number, _)| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        .map_or(0, |(number, _)| {
            OPEN.len_utf8() + number.len() + CLOSE.len_utf8()
        })
}

/// The bytes at the start of `text` that are hidden. `before` is the character
/// it follows.
fn private(text: &str, before: char) -> usize {
    if before == '\n' && text.starts_with('>') {
        return text.find('\n').unwrap_or(text.len());
    }
    if let Some((code, _)) = text
        .strip_prefix("```")
        .and_then(|rest| rest.split_once("```"))
    {
        return code.len() + 6;
    }
    for (open, close) in PAIRS {
        if let Some(at) = text.strip_prefix(open).and_then(|rest| rest.find(close)) {
            return open.len_utf8() + at + close.len_utf8();
        }
    }
    if !before.is_alphanumeric()
        && let Some(length) = quoted(text)
    {
        return length;
    }
    // The user's own would pass for ours.
    if text.starts_with([OPEN, CLOSE]) {
        return OPEN.len_utf8();
    }
    // Markup and brackets around it are sent, to stay where they are.
    if before.is_alphanumeric() || text.starts_with(['*', '_', '~', '(', '[', '{']) {
        return 0;
    }
    let ends = |c: char| c.is_whitespace() || c == '"' || PAIRS.iter().any(|(open, _)| *open == c);
    let token = &text[..text.find(ends).unwrap_or(text.len())];
    if is_private(token) { token.len() } else { 0 }
}

/// The bytes of the quotation `text` starts with. Its sign is also that of
/// inches, which follow a number: one of those begins nothing, and ends a
/// quotation only when no other does.
fn quoted(text: &str) -> Option<usize> {
    let inside = text.strip_prefix('"')?;
    if inside.starts_with(char::is_whitespace) {
        return None;
    }
    let signs = inside.match_indices('"').map(|(at, _)| {
        let before = inside[..at].chars().next_back().unwrap_or('"');
        (at, before)
    });
    let mut signs = signs.peekable();
    while let Some((at, before)) = signs.next() {
        let another = signs.peek().is_some_and(|(_, next)| !next.is_whitespace());
        if !before.is_whitespace() && !(before.is_numeric() && another) {
            return Some(at + 2);
        }
    }
    None
}

/// Whether a run without spaces is anything but words: what has a number, a
/// name after `@` or `#`, a sign inside as links, paths and codes do, or is an
/// emoticon.
fn is_private(token: &str) -> bool {
    let mut before = [' '; 2];
    let joined = token.chars().any(|c| {
        let joins = before[0].is_alphanumeric()
            && "./\\_:=&+%$|".contains(before[1])
            && c.is_alphanumeric();
        before = [before[1], c];
        joins
    });
    joined
        || token.contains(|c: char| c.is_numeric() || "@#".contains(c))
        || token.contains("://")
        || token.starts_with('/')
        || token.starts_with([':', ';', '='])
            && token.chars().nth(1).is_some()
            && token.chars().nth(4).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text with its marks filled in again.
    fn whole(masked: &Masked) -> String {
        let mut text = String::new();
        let mut rest = masked.text.as_str();
        while let Some(next) = rest.chars().next() {
            let length = mark(rest).max(next.len_utf8());
            text.push_str(masked.behind(&rest[..length]).unwrap_or(&rest[..length]));
            rest = &rest[length..];
        }
        text
    }

    #[test]
    fn what_is_private_is_not_sent() {
        for (text, sent) in [
            ("veja https://x.com/a?b=c. e fala", "veja ⟦1⟧ e fala"),
            ("manda pra ana@x.com.br ja", "manda pra ⟦1⟧ ja"),
            ("site parlo.app é bom", "site ⟦1⟧ é bom"),
            ("o pix é 123.456.789-09", "o pix é ⟦1⟧"),
            ("codigo AB12-x ok", "codigo ⟦1⟧ ok"),
            ("R$ 50,00 as 10h30", "R$ ⟦1⟧ as ⟦2⟧"),
            ("@15550001111 leu #promo", "⟦1⟧ leu ⟦2⟧"),
            ("roda `git pusk` ai", "roda ⟦1⟧ ai"),
            ("```\nlet x\n``` ve", "⟦1⟧ ve"),
            ("ela disse \"vou nao\" ontem", "ela disse ⟦1⟧ ontem"),
            ("disse:“vou nao”, sim", "disse:⟦1⟧, sim"),
            ("disse \"vou\nnao\" ok", "disse ⟦1⟧ ok"),
            ("roda `a\nb` ok", "roda ⟦1⟧ ok"),
            (
                "a tela de 24\" chegou\nela disse \"segredo meu\" ok",
                "a tela de ⟦1⟧\" chegou\nela disse ⟦2⟧ ok",
            ),
            ("disse \"a tela de 24\" chegou\" ok", "disse ⟦1⟧ ok"),
            ("de 24\", e a \"de ana\" ok", "de ⟦1⟧\", e a ⟦2⟧ ok"),
            ("era \"de 24\" e \"de ana\" ok", "era ⟦1⟧ e ⟦2⟧ ok"),
            (
                "disse:\"vou\", (\"nao\") *\"sei\"*",
                "disse:⟦1⟧, (⟦2⟧) *⟦3⟧*",
            ),
            ("> atrazado\nvoce vem", "⟦1⟧\nvoce vem"),
            ("*https://x.com* oi", "*⟦1⟧ oi"),
            ("oi :) tudo ;-) bem :D", "oi ⟦1⟧ tudo ⟦2⟧ bem ⟦3⟧"),
            ("usa ~/a e C:\\b\\c", "usa ~⟦1⟧ e ⟦2⟧"),
            ("senha_do_wifi", "⟦1⟧"),
        ] {
            let masked = Masked::new(text);
            assert_eq!(masked.text, sent, "{text}");
            assert_eq!(whole(&masked), text);
        }
    }

    #[test]
    fn words_punctuation_markup_and_emoji_are_sent() {
        for text in [
            "voce nao vem? *serio* _mesmo_...",
            "guarda-chuva d'agua (sim)",
            "ola👍🏽 tudo bem ❤️",
            "uma aspa\" solta",
            "a > b",
        ] {
            assert_eq!(Masked::new(text).text, text);
        }
    }

    #[test]
    fn a_mark_the_user_typed_is_not_taken_for_ours() {
        let masked = Masked::new("veja ⟦1⟧ e 42");
        assert_eq!(masked.text, "veja ⟦1⟧⟦2⟧ e ⟦3⟧");
        assert_eq!(whole(&masked), "veja ⟦1⟧ e 42");
        assert_eq!(masked.behind("⟦4⟧"), None);
        assert_eq!(masked.behind("⟦0⟧"), None);
    }
}
