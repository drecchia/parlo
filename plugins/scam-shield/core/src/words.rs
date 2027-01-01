//! A text as the rules read it: sentences of words without accents, disguises
//! or case, and a small language for phrases.
//!
//! [`clean`] comes first, once for each text. Everything else here and in the
//! other rules counts on it: no character is left that nobody sees.

/// One word, twice: in lowercase as it was written, and [`fold`]ed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Word {
    pub raw: String,
    pub fold: String,
    /// It began with a capital letter.
    pub capital: bool,
    /// A comma follows it.
    pub comma: bool,
    /// An excuse begins here: see [`crate::excuses`].
    pub excuse: bool,
}

impl Word {
    /// No phrase finds it any more. Its place stays.
    pub fn mute(&mut self) {
        self.raw.clear();
        self.fold.clear();
    }
}

pub type Sentence = Vec<Word>;

/// How many other words may stand between two parts of a phrase.
const GAP: usize = 3;

/// How far apart the words of a phrase may stand.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// As the phrase says.
    Near,
    /// And further where an excuse was put between two of them.
    OverExcuses,
}

/// How long an excuse in the middle of a phrase may be.
const EXCUSE: usize = 10;

/// Cuts a [`clean`] text into sentences.
pub fn sentences(text: &str) -> Vec<Sentence> {
    let mut all = Vec::new();
    let mut sentence = Sentence::new();
    let mut word = Word::default();
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        if matches!(char, '\'' | '’') {
            continue;
        }
        // The signs of money are read alike.
        let char = match char {
            '£' | '€' => '$',
            _ => char,
        };
        if char.is_alphanumeric() || char == '$' {
            if word.raw.is_empty() {
                word.capital = char.is_uppercase();
            }
            word.raw.extend(char.to_lowercase());
            // "R$500" is two words.
            if char == '$' {
                end_word(&mut word, &mut sentence);
            }
            continue;
        }
        end_word(&mut word, &mut sentence);
        // A line that only breaks where it was full.
        let goes_on = char == '\n' && chars.peek().is_some_and(|next| next.is_lowercase());
        if (char == ',' || goes_on)
            && let Some(last) = sentence.last_mut()
        {
            last.comma = true;
        }
        let ends = match char {
            '!' | '?' | ';' | '…' => true,
            '\n' => !goes_on,
            // Not the one of "1.500".
            '.' | ':' => chars.peek().is_none_or(|next| next.is_whitespace()),
            _ => false,
        };
        if ends && !sentence.is_empty() {
            all.push(std::mem::take(&mut sentence));
        }
    }
    end_word(&mut word, &mut sentence);
    if !sentence.is_empty() {
        all.push(sentence);
    }
    all
}

fn end_word(word: &mut Word, sentence: &mut Sentence) {
    if !word.raw.is_empty() {
        word.fold = fold(&word.raw);
        sentence.push(std::mem::take(word));
    }
}

/// The text as a reader sees it, which is all that the rules may look at:
///
/// - Characters that draw nothing are dropped, so they neither join nor split
///   words. Accents that stand on their own are joined to their letter.
/// - White space becomes one line break if there is one in it, or one space.
pub fn clean(text: &str) -> String {
    let mut seen = String::with_capacity(text.len());
    let mut space = None;
    for char in text.chars().filter(|char| !draws_nothing(*char)) {
        if matches!(char, '\n' | '\u{2028}' | '\u{2029}') {
            space = Some('\n');
        } else if char.is_whitespace() {
            space = space.or(Some(' '));
        } else if matches!(char, '\u{300}'..='\u{36f}') {
            // Of all accents, the rules ask only for that of "é".
            let joined = match (char, seen.chars().next_back()) {
                ('\u{301}', Some('e')) => 'é',
                ('\u{301}', Some('E')) => 'É',
                _ => continue,
            };
            seen.pop();
            seen.push(joined);
        } else {
            seen.extend(space.take().filter(|_| !seen.is_empty()));
            seen.push(char);
        }
    }
    seen
}

/// Unicode's `Default_Ignorable_Code_Point`, the controls but for the line
/// break and the tab, and the blank of Braille.
fn draws_nothing(char: char) -> bool {
    (char.is_control() && !matches!(char, '\n' | '\t'))
        || matches!(char,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fff8}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}')
}

/// The text with a space for each character that some draw as one and others as
/// nothing: blanks as wide as a letter, and old breaks of lines and pages. None
/// without any.
pub fn with_blanks_as_spaces(text: &str) -> Option<String> {
    const BLANKS: [char; 7] = [
        '\u{b}', '\u{c}', '\r', '\u{85}', '\u{2800}', '\u{3164}', '\u{ffa0}',
    ];
    text.contains(BLANKS).then(|| text.replace(BLANKS, " "))
}

/// Without accents, and with the letters of other alphabets that stand among
/// Latin ones read as the Latin ones they look like.
pub fn fold(word: &str) -> String {
    let plain: String = word.chars().filter_map(plain).collect();
    let mixed = plain.chars().any(|char| char.is_ascii_alphabetic());
    if !mixed || plain.is_ascii() {
        return plain;
    }
    plain
        .chars()
        .map(|char| latin_twin(char).unwrap_or(char))
        .collect()
}

/// A letter in lowercase without its accent, or the letter that a decorated
/// one (`𝗣`, `Ｐ`) stands for.
fn plain(char: char) -> Option<char> {
    const MATH: u32 = 0x1d400;
    let code = u32::from(char);
    let char = match code {
        0xff01..=0xff5e => char::from_u32(code - 0xfee0)?,
        // Alphabets of 52 letters, one after the other.
        0x1d400..=0x1d6a3 => char::from(
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"[((code - MATH) % 52) as usize],
        ),
        0x1d7ce..=0x1d7ff => char::from(b"0123456789"[((code - 0x1d7ce) % 10) as usize]),
        _ => char,
    };
    let char = char.to_lowercase().next()?;
    Some(match char {
        'à'..='å' | 'ā' | 'ă' | 'ą' | '\u{1ea0}'..='\u{1eb7}' | 'ª' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ė' | 'ę' | 'ě' | '\u{1eb8}'..='\u{1ec7}' => 'e',
        'ğ' | 'ġ' | 'ģ' => 'g',
        'ì'..='ï' | 'ī' | 'į' | 'ı' | '\u{1ec8}'..='\u{1ecb}' => 'i',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ő' | '\u{1ecc}'..='\u{1ee3}' | 'º' => 'o',
        'ŕ' | 'ř' => 'r',
        'ś' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ț' => 't',
        'ù'..='ü' | 'ū' | 'ů' | 'ű' | '\u{1ee4}'..='\u{1ef1}' => 'u',
        'ý' | 'ÿ' | '\u{1ef2}'..='\u{1ef9}' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        _ => char,
    })
}

/// The Latin letter that one of another alphabet is drawn as.
pub fn latin_twin(char: char) -> Option<char> {
    Some(match char {
        'а' | 'α' => 'a',
        'с' => 'c',
        'ԁ' => 'd',
        'е' | 'ε' => 'e',
        'ɡ' => 'g',
        'һ' => 'h',
        'і' | 'ι' => 'i',
        'ј' => 'j',
        'к' | 'κ' => 'k',
        'ӏ' => 'l',
        'м' => 'm',
        'о' | 'ο' => 'o',
        'р' | 'ρ' => 'p',
        'ԛ' => 'q',
        'ѕ' => 's',
        'т' | 'τ' => 't',
        'υ' => 'u',
        'ν' => 'v',
        'ԝ' => 'w',
        'х' | 'χ' => 'x',
        'у' => 'y',
        _ => return None,
    })
}

/// Whether the sentence has the phrase: its parts in their order, with at most
/// three other words between two of them.
///
/// Parts stand between spaces. `a|b` is either, `+a` comes right after the part
/// before, `a*` is any word that begins so, `#` is a number, and `.` right after
/// a part is the end of the sentence or a comma. One with an accent is looked for as it was
/// written, which tells "é" from "e".
pub fn has(sentence: &[Word], phrase: &str) -> bool {
    find(sentence, phrase, Reach::Near, &mut |_, _| true)
}

/// Whether the sentence has one of the phrases.
pub fn has_any(sentence: &[Word], phrases: &[&str]) -> bool {
    phrases.iter().any(|phrase| has(sentence, phrase))
}

/// Whether the sentence has one of the phrases where nothing of `others` stands
/// in it: "me manda um pix" and not "me manda sua chave pix", also when it has
/// both.
pub fn has_apart(sentence: &[Word], phrases: &[&str], others: &[&str], reach: Reach) -> bool {
    let mut of_others = vec![false; sentence.len()];
    for other in others {
        find(sentence, other, Reach::Near, &mut |first, last| {
            of_others[first..=last].fill(true);
            false
        });
    }
    phrases.iter().any(|phrase| {
        find(sentence, phrase, reach, &mut |first, last| {
            !of_others[first..=last].contains(&true)
        })
    })
}

/// Goes through the places of a phrase, its first and its last word, until one
/// is accepted.
fn find(
    sentence: &[Word],
    phrase: &str,
    reach: Reach,
    accept: &mut dyn FnMut(usize, usize) -> bool,
) -> bool {
    let (part, rest) = phrase.split_once(' ').unwrap_or((phrase, ""));
    (0..sentence.len()).any(|at| {
        is(&sentence[at], part) && goes_on(sentence, rest, reach, at, &mut |last| accept(at, last))
    })
}

/// Goes through the ends of a phrase of which `last` is the last word so far.
fn goes_on(
    sentence: &[Word],
    phrase: &str,
    reach: Reach,
    last: usize,
    accept: &mut dyn FnMut(usize) -> bool,
) -> bool {
    if phrase.is_empty() {
        return accept(last);
    }
    let (part, rest) = phrase.split_once(' ').unwrap_or((phrase, ""));
    if part == "." {
        let ends = last + 1 == sentence.len() || sentence[last].comma;
        return ends && accept(last);
    }
    let (part, near) = match part.strip_prefix('+') {
        Some(part) => (part, 0),
        None => (part, GAP),
    };
    let far = match reach {
        Reach::Near => 0,
        Reach::OverExcuses => EXCUSE,
    };
    let end = sentence.len().min(last + near + far + 2);
    (last + 1..end).any(|at| {
        let over = || sentence[last + 1..at].iter().any(|word| word.excuse);
        is(&sentence[at], part)
            && (at <= last + near + 1 || over())
            && goes_on(sentence, rest, reach, at, accept)
    })
}

fn is(word: &Word, part: &str) -> bool {
    part.split('|').any(|wanted| {
        if wanted == "#" {
            return word.fold.starts_with(|char: char| char.is_ascii_digit());
        }
        let word = match wanted.is_ascii() {
            true => &word.fold,
            false => &word.raw,
        };
        match wanted.strip_suffix('*') {
            Some(start) => word.starts_with(start),
            None => word == wanted,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folded(text: &str) -> Vec<Vec<String>> {
        sentences(&clean(text))
            .into_iter()
            .map(|sentence| sentence.into_iter().map(|word| word.fold).collect())
            .collect()
    }

    fn says(text: &str, phrase: &str) -> bool {
        sentences(&clean(text))
            .iter()
            .any(|words| has(words, phrase))
    }

    #[test]
    fn a_sentence_ends_where_it_is_over() {
        assert_eq!(
            folded("Troquei de número! Manda R$1.500,00. Ok"),
            [
                vec!["troquei", "de", "numero"],
                vec!["manda", "r$", "1", "500", "00"],
                vec!["ok"],
            ]
        );
    }

    #[test]
    fn a_disguise_does_not_hide_a_word() {
        // A zero-width space, a Cyrillic letter, bold letters, wide ones and a
        // loose accent.
        for text in [
            "p\u{200b}ix",
            "рix",
            "\u{1d5e3}\u{1d5f6}\u{1d605}",
            "ＰＩＸ",
            "pi\u{301}x",
        ] {
            assert_eq!(folded(text), [["pix"]], "{text:?}");
        }
        // Russian stays Russian.
        assert_eq!(folded("сор"), [["сор"]]);
    }

    #[test]
    fn a_text_is_cleaned_to_what_is_seen() {
        for (text, seen) in [
            ("a\u{200b} b", "a b"),
            ("a \u{200b}b", "a b"),
            ("a\u{200b}b", "ab"),
            ("a \n b", "a\nb"),
            ("a\u{200b}\n\u{200b} \tb", "a\nb"),
            ("a\r\nb", "a\nb"),
            ("a\u{2028}b", "a\nb"),
            ("\u{206a} a \u{206a}", "a"),
            ("voce\u{302} e\u{301}", "voce é"),
            ("e\u{200b}\u{301}", "é"),
            ("", ""),
        ] {
            assert_eq!(clean(text), seen, "{text:?}");
        }
    }

    /// Every one of them, wherever it stands.
    #[test]
    fn no_invisible_character_is_left() {
        let text = "Oi mãe, me faz um pix de 900?\nUrgente";
        let ranges = [
            0xad..=0xad,
            0x34f..=0x34f,
            0x61c..=0x61c,
            0x115f..=0x1160,
            0x17b4..=0x17b5,
            0x180b..=0x180f,
            0x200b..=0x200f,
            0x202a..=0x202e,
            0x2060..=0x206f,
            0x3164..=0x3164,
            0xfe00..=0xfe0f,
            0xfeff..=0xfeff,
            0xffa0..=0xffa0,
            0xfff0..=0xfff8,
            0x1bca0..=0x1bca3,
            0x1d173..=0x1d17a,
            0xe0000..=0xe0fff,
            0..=8,
            0xb..=0x1f,
            0x7f..=0x9f,
        ];
        for char in ranges.into_iter().flatten().filter_map(char::from_u32) {
            for at in text.char_indices().map(|(at, _)| at).chain([text.len()]) {
                let sown = format!("{}{char}{}", &text[..at], &text[at..]);
                assert_eq!(clean(&sown), text, "U+{:04X} at {at}", u32::from(char));
            }
        }
    }

    #[test]
    fn a_phrase_is_found_in_its_order_and_reach() {
        assert!(says("me faz um favor, um pix", "me faz pix"));
        assert!(!says(
            "me faz um grande e enorme favor, um pix",
            "me faz pix"
        ));
        assert!(!says("pix? me faz rir", "me faz pix"));
        assert!(says("meu novo número", "novo +numero"));
        assert!(!says("novo endereço e número", "novo +numero"));
        assert!(says("conta bloqueada", "conta bloquead*"));
        assert!(says("manda 200", "manda #"));
        assert!(says("pode me passar?", "passar ."));
        assert!(!says("pode me passar o sal?", "passar ."));
        // The first "me" leads nowhere, and the second one does.
        assert!(says("me liga e me manda pix", "me +manda pix"));
    }

    #[test]
    fn an_accent_tells_to_be_from_and() {
        assert!(says("é a Ana", "é a"));
        assert!(says("e\u{301} a Ana", "é a"));
        assert!(!says("e a Ana", "é a"));
    }
}
