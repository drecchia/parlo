//! How text is measured: extended grapheme clusters and UAX #29 words, on
//! the text exactly as given (no normalization, no trimming).

use unicode_segmentation::UnicodeSegmentation;

/// Extended grapheme clusters: a space, a line break, an emoji with its
/// modifiers, or `\r\n` each count one.
pub(crate) fn graphemes(text: &str) -> u64 {
    text.graphemes(true).count() as u64
}

/// UAX #29 words holding a letter or a digit. Punctuation or an emoji alone
/// count nothing; each ideograph counts one.
pub(crate) fn words(text: &str) -> u64 {
    text.unicode_words().count() as u64
}

/// The received messages a preparation reads: their words and how many they
/// were. Empty when there is nothing new to read, which costs no reading
/// time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    words: u64,
    messages: u32,
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one received message's text or caption.
    pub fn add(&mut self, text: &str) -> &mut Self {
        self.words = self.words.saturating_add(words(text));
        self.messages = self.messages.saturating_add(1);
        self
    }

    /// Words read, before `read_max_words` caps them.
    pub fn words(&self) -> u64 {
        self.words
    }

    pub fn messages(&self) -> u32 {
        self.messages
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_graphemes_and_words_as_uax_29() {
        // Combining accent, a family emoji joined with ZWJ, a flag, CRLF.
        assert_eq!(graphemes("e\u{301}"), 1);
        assert_eq!(graphemes("👨\u{200d}👩\u{200d}👧"), 1);
        assert_eq!(graphemes("🇧🇷"), 1);
        assert_eq!(graphemes("a\r\nb"), 3);
        assert_eq!(graphemes(" \n"), 2);
        assert_eq!(words("Olá, mundo! 👍 ..."), 2);
        assert_eq!(words("👍"), 0);
        assert_eq!(words("?!"), 0);
        assert_eq!(words("你好世界"), 4);
        assert_eq!(words("R$ 3,50 hoje"), 3);
        assert_eq!(words("  leading and trailing  "), 3);
    }

    #[test]
    fn context_sums_words_and_counts_messages() {
        let mut context = Context::new();
        assert_eq!((context.words(), context.messages()), (0, 0));
        context.add("one two").add("👍").add("three");
        assert_eq!((context.words(), context.messages()), (3, 3));
    }
}
