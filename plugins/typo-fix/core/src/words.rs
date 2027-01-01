//! Words: which the user wants as they are, and when two are the same one
//! spelled otherwise.

use std::collections::HashSet;

use unicode_normalization::UnicodeNormalization;

use crate::pairs;

/// Short forms and spellings people choose, and words of a region, which a
/// model likes to write out.
/// Those without a vowel ("vc", "blz", "thx") are told by that.
const INFORMAL: &str = "\
abs aham aki arretado axo bão bele bora cadê ce cê ces cês cume cumé dum duma eh fio guri mano \
mermo mermã mermão mermao muié naum ne nóis nois num numa obg ocê oce ocês oces oq oxe oxente \
oxi perai peraí pra pras pro pros prum pruma simbora sla sô ta tao tamo tava tavam tchê tche \
trem tri uai uhum vamo véi vei véio visse voceis vocêis xau ain't aint bruh cuz dunno finna \
gimme gonna gotta gotcha idk imma imo innit kinda lemme lmao lol nah nope omg outta sorta tho \
tryna ur wanna ya y'all yall yep yup";

/// Longer runs are no word: the changes in one are not measured.
const LONGEST: usize = 64;

/// The user's own words to leave alone.
#[derive(Clone, Debug, Default)]
pub struct Dictionary(HashSet<String>);

impl Dictionary {
    /// Reads the setting: words separated by commas, spaces or lines.
    pub fn new(written: &str) -> Self {
        let words = written.split(|c: char| c.is_whitespace() || ",;".contains(c));
        Self(
            words
                .map(|word| word.trim_matches(|c| !is_letter(c)).to_lowercase())
                .filter(|word| !word.is_empty())
                .collect(),
        )
    }

    pub fn has(&self, word: &str) -> bool {
        self.0.contains(&word.to_lowercase())
    }

    /// Whether `word` stays as it is: one of these, slang, a laugh, or what
    /// looks like a name. `first` says that it begins a sentence, where any
    /// word has a capital, and `shouting` that the whole text is in capitals.
    pub fn keeps(&self, word: &str, first: bool, shouting: bool) -> bool {
        let lower = word.to_lowercase();
        self.0.contains(&lower)
            || INFORMAL.split_whitespace().any(|word| word == lower)
            || is_short_form(word)
            || is_drawn_out(&lower)
            || is_name(word, first, shouting)
    }
}

/// A letter, or an accent that follows one as a character of its own.
pub fn is_letter(c: char) -> bool {
    c.is_alphabetic() || ('\u{300}'..='\u{36f}').contains(&c)
}

fn is_short_form(word: &str) -> bool {
    let letters = fold(word);
    letters.iter().all(char::is_ascii) && !letters.iter().any(|c| "aeiouy".contains(*c))
}

/// "siiiim", "hahaha".
fn is_drawn_out(lower: &str) -> bool {
    let letters: Vec<char> = lower.chars().collect();
    letters
        .windows(3)
        .any(|three| three[0] == three[1] && three[1] == three[2])
        || letters.len() >= 4 && letters.iter().collect::<HashSet<_>>().len() <= 2
}

fn is_name(word: &str, first: bool, shouting: bool) -> bool {
    let mut letters = word.chars().filter(|c| c.is_alphabetic());
    let capital = letters.next().is_some_and(char::is_uppercase);
    let capitals = letters.filter(|c| c.is_uppercase()).count();
    if capital && !first {
        return !shouting;
    }
    // "NAO" is often written for force.
    !shouting && capitals > 0 && word.to_lowercase() != pairs::NAO.0
}

/// The letters alone, without accents or capitals.
pub fn fold(text: &str) -> Vec<char> {
    text.nfd()
        .filter(|c| c.is_alphabetic())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether nobody could see a difference: an accent can be a character of its
/// own.
pub fn looks_alike(a: &str, b: &str) -> bool {
    a.nfc().eq(b.nfc())
}

/// How far two folded words are apart: letters put in, left out or replaced,
/// and neighbours swapped. None for what is too long to be words.
pub fn distance(a: &[char], b: &[char]) -> Option<usize> {
    if a == b {
        return Some(0);
    }
    if a.len().max(b.len()) > LONGEST {
        return None;
    }
    let mut before = vec![0; b.len() + 1];
    let mut last: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let replaced = last[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            row[j] = replaced.min(last[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                row[j] = row[j].min(before[j - 2] + 1);
            }
        }
        before = std::mem::replace(&mut last, row);
    }
    last.pop()
}

/// The distance between `from`, one word or two, and the word or two it became,
/// while that is spelling and not another word. None when it is.
pub fn respelled(from: &[&str], to: &[&str]) -> Option<usize> {
    let (a, b) = (fold(&from.concat()), fold(&to.concat()));
    let apart = distance(&a, &b)?;
    let most = if from.len() == to.len() {
        match a.len().max(b.len()) {
            0..=4 => 1,
            5..=8 => 2,
            _ => 3,
        }
    } else {
        // "casa" that became "a casa" has a new word, not a split one.
        let whole = |one: &[&str], parts: &[&str]| {
            parts.len() == 2 && parts.iter().any(|part| fold(part) == fold(&one.concat()))
        };
        if whole(from, to) || whole(to, from) {
            return None;
        }
        1
    };
    (apart <= most).then_some(apart)
}

/// Whether `to` can leave without being shown: it is one of the few words that
/// cannot have been meant otherwise. A word of capitals may be an acronym.
pub fn is_plain(from: &str, to: &str) -> bool {
    let in_capitals = from.chars().nth(1).is_some() && !from.contains(char::is_lowercase);
    let (from_lower, to_lower) = (from.to_lowercase(), to.to_lowercase());
    (from_lower.as_str(), to_lower.as_str()) == pairs::NAO
        || !in_capitals && pairs::is_safe(&from_lower, &to_lower)
}

/// `to` in the capitals of `from`: how the user writes those is not corrected.
pub fn in_capitals_of(from: &str, to: &str) -> String {
    let lower = to.to_lowercase();
    if !from.chars().any(char::is_uppercase) {
        return lower;
    }
    // Letter by letter, for a key held too long: "nAO".
    if lower == pairs::NAO.1 && from.chars().count() == 3 {
        let pairs = from.chars().zip(to.chars());
        let like = pairs.map(|(from, to)| match from.is_uppercase() {
            true => to.to_uppercase().to_string(),
            false => to.to_lowercase().to_string(),
        });
        return like.collect();
    }
    let letters = from.chars().filter(|c| c.is_alphabetic()).count();
    if letters > 1 && !from.chars().any(char::is_lowercase) {
        return to.to_uppercase();
    }
    let mut rest = lower.chars();
    let first = rest.next().into_iter().flat_map(char::to_uppercase);
    first.chain(rest.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slang_laughs_and_the_users_words_stay() {
        let own = Dictionary::new("Recieve, Zé;  tabajara\nGuarda-Roupa, , \"xis\"");
        for word in [
            "vc",
            "VCS",
            "tbm",
            "blz",
            "pq",
            "n",
            "q",
            "kkkk",
            "rsrs",
            "hahaha",
            "siiim",
            "pra",
            "thx",
            "gonna",
            "u",
            "recieve",
            "zé",
            "TABAJARA",
            "guarda-roupa",
            "xis",
        ] {
            let kept = own.keeps(word, true, false);
            // One vowel is a word ("a", "e", "é"), which has accents to fix.
            assert_eq!(kept, word != "u", "{word}");
        }
        for word in ["voce", "atrazado", "teh", "e", "nao", "нет"] {
            assert!(!own.keeps(word, true, false), "{word}");
        }
    }

    #[test]
    fn a_capital_inside_a_sentence_is_a_name() {
        let none = Dictionary::default();
        assert!(none.keeps("Thiago", false, false));
        assert!(!none.keeps("Voce", true, false));
        for word in ["iPhone", "GitHub", "INSS"] {
            assert!(none.keeps(word, true, false), "{word}");
        }
        // Everything has capitals, so they say nothing.
        assert!(!none.keeps("ATRAZADO", false, true));
    }

    #[test]
    fn a_word_is_the_same_while_only_its_spelling_changed() {
        for (from, to) in [
            (&["voce"][..], &["você"][..]),
            (&["atrazado"], &["atrasado"]),
            (&["teh"], &["the"]),
            (&["recieve"], &["receive"]),
            (&["definately"], &["definitely"]),
            (&["menino"], &["meninos"]),
            (&["dont"], &["don't"]),
            (&["oje"], &["hoje"]),
            (&["concerteza"], &["com", "certeza"]),
            (&["derrepente"], &["de", "repente"]),
            (&["em", "baixo"], &["embaixo"]),
            (&["guarda", "chuva"], &["guarda-chuva"]),
            (&["cafe\u{301}"], &["café"]),
        ] {
            assert!(respelled(from, to).is_some(), "{from:?} {to:?}");
        }
        for (from, to) in [
            (&["legal"][..], &["ótimo"][..]),
            (&["casa"], &["lar"]),
            (&["chato"], &["cansado"]),
            (&["quero"], &["gostaria"]),
            (&["vc"], &["você"]),
            (&["is"], &["isn't"]),
            (&["casa"], &["a", "casa"]),
            (&["nao", "vou"], &["vou"]),
            (&["bom"], &["muito", "bom"]),
        ] {
            assert_eq!(respelled(from, to), None, "{from:?} {to:?}");
        }
    }

    #[test]
    fn capitals_are_the_users() {
        for (from, to, written) in [
            ("voce", "Você", "você"),
            ("i'm", "I'm", "i'm"),
            ("Voce", "você", "Você"),
            ("NAO", "não", "NÃO"),
            ("E", "é", "É"),
            ("AGENTE", "a gente", "A GENTE"),
        ] {
            assert_eq!(in_capitals_of(from, to), written);
        }
    }
}
