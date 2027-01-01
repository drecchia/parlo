//! What a name says: whether the person is in the contacts, and whether two
//! names are of the same one.

use crate::words::{Sentence, Word, clean, sentences};

/// Whether Parlo shows a name from the phone's contacts. For anybody else it
/// has the number, or the name of their own profile behind a `~`.
pub fn is_saved(name: &str) -> bool {
    let name = name.trim();
    let number = name.chars().all(|char| {
        char.is_ascii_digit() || char.is_whitespace() || matches!(char, '+' | '(' | ')' | '-' | '∙')
    });
    !number && !name.starts_with('~')
}

/// The name of their own profile, where Parlo has no number to show instead.
pub fn of_profile(name: &str) -> Option<Vec<Word>> {
    let name = name.trim().strip_prefix('~')?;
    Some(words(name))
}

/// The words of a name as they are compared, in one text.
pub fn key(name: &str) -> String {
    let words: Vec<String> = words(name).into_iter().map(|word| word.fold).collect();
    words.join(" ")
}

fn words(name: &str) -> Vec<Word> {
    sentences(&clean(name)).into_iter().flatten().collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Likeness {
    /// Only the first name, which many people share.
    First,
    /// The whole name there is.
    Whole,
    /// The whole name, and it has two words or more: hardly by chance.
    Full,
}

/// No names of anybody: "Dr", "Tia", and the "da" of "Maria da Silva".
fn is_small(word: &str) -> bool {
    const TITLES: [&str; 14] = [
        "dr",
        "dra",
        "sr",
        "sra",
        "seu",
        "dona",
        "tio",
        "tia",
        "prof",
        "professor",
        "professora",
        "mr",
        "mrs",
        "aunt",
    ];
    TITLES.contains(&word) || LINKS.contains(&word)
}

const LINKS: [&str; 6] = ["da", "das", "de", "do", "dos", "e"];

/// How alike a name somebody gives is to that of a contact, by its [`key`].
/// What was said may go on after the name.
pub fn alike(said: &[Word], contact: &str) -> Option<Likeness> {
    let contact: Vec<&str> = contact.split(' ').filter(|word| !word.is_empty()).collect();
    let same = said
        .iter()
        .zip(&contact)
        .take_while(|(said, known)| said.fold == **known)
        .count();
    let names = || contact[..same].iter().filter(|word| !is_small(word));
    if names().count() >= 2 {
        return Some(Likeness::Full);
    }
    let first = names().next()?;
    if same == contact.len() && !goes_on(&said[same..]) {
        return Some(Likeness::Whole);
    }
    (first.len() >= 3).then_some(Likeness::First)
}

/// Whether the name goes on: "Ana Paula", "Ana da imobiliária".
fn goes_on(rest: &[Word]) -> bool {
    rest.first().is_some_and(|next| {
        next.capital || LINKS.contains(&next.fold.as_str()) || matches!(&*next.fold, "from" | "at")
    })
}

/// What stands after each "aqui é a", "meu nome é" or "this is".
pub fn introduced(all: &[Sentence]) -> Vec<Vec<Word>> {
    const LONGEST: usize = 6;
    const MOST: usize = 8;
    const BEFORE: [&[&str]; 15] = [
        &["aqui", "e", "a|o"],
        &["aqui", "e"],
        &["é|eh", "a|o"],
        &["aqui", "quem", "fala", "e", "a|o"],
        &["sou", "a|o"],
        &["sou"],
        &["meu", "nome", "e"],
        &["me", "chamo"],
        &["this", "is"],
        &["its"],
        &["it", "is"],
        &["im"],
        &["i", "am"],
        &["my", "name", "is"],
        &["my", "names"],
    ];
    let is = |word: &Word, wanted: &str| {
        wanted
            .split('|')
            .any(|wanted| word.raw == wanted || (wanted.is_ascii() && word.fold == wanted))
    };
    let mut names = Vec::new();
    for sentence in all {
        for at in 0..sentence.len() {
            for before in BEFORE {
                let words = sentence.get(at..at + before.len());
                if words.is_some_and(|words| words.iter().zip(before).all(|(w, b)| is(w, b))) {
                    let name = sentence[at + before.len()..].iter().take(LONGEST);
                    names.push(name.cloned().collect());
                }
            }
        }
    }
    names.retain(|name: &Vec<Word>| !name.is_empty());
    names.truncate(MOST);
    names
}

const RELATIVES: [&str; 29] = [
    "mae", "maezinha", "mamae", "mainha", "pai", "paizinho", "papai", "painho", "filho", "filha",
    "filhao", "vo", "vovo", "neto", "neta", "sobrinho", "sobrinha", "mum", "mummy", "mom", "mommy",
    "dad", "daddy", "papa", "son", "grandma", "grandpa", "nan", "eldest",
];

/// Whom the sentence begins by calling.
fn called(sentence: &[Word]) -> Option<&str> {
    const GREETINGS: [&str; 15] = [
        "oi", "ola", "oie", "bom", "boa", "dia", "tarde", "noite", "benca", "hi", "hey", "heyy",
        "hello", "good", "morning",
    ];
    let mut words = sentence.iter().map(|word| word.fold.as_str());
    words.find(|word| !GREETINGS.contains(word))
}

/// Whether the sentence begins by calling a relative: "Oi mãe".
pub fn calls_a_relative(sentence: &[Word]) -> bool {
    called(sentence).is_some_and(|word| RELATIVES.contains(&word))
}

/// The same of an aunt or an uncle, which in Brazil any child calls a teacher,
/// and a shop its customer.
pub fn calls_an_aunt(sentence: &[Word]) -> bool {
    called(sentence).is_some_and(|word| matches!(word, "tia" | "tio"))
}

/// Whether what somebody calls themselves is a relative: "é a mãe", "it's your
/// son". "A mãe da Sofia" is somebody else's.
pub fn is_a_relative(name: &[Word]) -> bool {
    const YOURS: [&str; 5] = ["seu", "sua", "teu", "your", "ur"];
    let mut words = name.iter().map(|word| word.fold.as_str());
    words
        .find(|word| !YOURS.contains(word))
        .is_some_and(|word| RELATIVES.contains(&word) || matches!(word, "tia" | "tio"))
        && !words
            .next()
            .is_some_and(|next| LINKS.contains(&next) || next == "of")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best(text: &str, contact: &str) -> Option<Likeness> {
        introduced(&sentences(text))
            .iter()
            .filter_map(|said| alike(said, &key(contact)))
            .max()
    }

    #[test]
    fn only_a_name_of_the_contacts_is_saved() {
        for name in ["Ana", "Loja 24 horas", "+ Saúde"] {
            assert!(is_saved(name), "{name}");
        }
        for name in [
            "+55 11 98765-4321",
            "+55∙∙∙∙∙∙∙∙12",
            "~Ana",
            "4915112345",
            "",
        ] {
            assert!(!is_saved(name), "{name}");
        }
        assert_eq!(of_profile("~Ana Souza 🌻").unwrap().len(), 2);
        assert_eq!(of_profile("+55 11 98765-4321"), None);
    }

    #[test]
    fn a_name_that_is_given_is_compared_with_the_one_that_is_known() {
        use Likeness::{First, Full, Whole};
        for (text, contact, like) in [
            ("Oi, aqui é a Ana Souza", "Ana Souza", Some(Full)),
            (
                "oi é a ana souza troquei de número",
                "Ana Souza Trabalho",
                Some(Full),
            ),
            ("Oi, é a Ana, troquei de número", "Ana", Some(Whole)),
            ("Oi, é a Ana", "Ana Souza", Some(First)),
            ("Oi, aqui é a Ana da imobiliária", "Ana", Some(First)),
            ("Meu nome é Ana Paula", "Ana", Some(First)),
            ("Hi, it's Bob Hill", "Bob Hill", Some(Full)),
            ("Oi, é a mãe", "Mãe", Some(Whole)),
            // "e" is "and".
            ("Encontrei o João e a Ana Souza", "Ana Souza", None),
            ("Aqui é o Dr Paulo", "Dr Pedro", None),
            ("Oi, tudo bem?", "Ana", None),
        ] {
            assert_eq!(best(text, contact), like, "{text} / {contact}");
        }
    }

    #[test]
    fn a_relative_is_called_first() {
        let calls = |text: &str| sentences(text).iter().any(|words| calls_a_relative(words));
        for text in ["Oi mãe", "Pai, me liga", "Hi mum!", "bom dia filho"] {
            assert!(calls(text), "{text}");
        }
        assert!(!calls("Vi sua mãe ontem"));
        assert!(!calls("Tia, a aula é hoje"));
    }

    #[test]
    fn somebody_elses_mother_is_no_relative() {
        let is = |text: &str| {
            introduced(&sentences(text))
                .iter()
                .any(|name| is_a_relative(name))
        };
        for text in ["Aqui é a mãe", "Oi, aqui é sua mãe", "It's your son"] {
            assert!(is(text), "{text}");
        }
        for text in ["Oi, sou a mãe da Sofia", "Aqui é o pai do Pedro"] {
            assert!(!is(text), "{text}");
        }
    }

    #[test]
    fn two_names_are_not_one_for_their_small_words() {
        use Likeness::{First, Full, Whole};
        for (text, contact, like) in [
            (
                "Oi, aqui é a Maria da escola",
                "Maria da Padaria",
                Some(First),
            ),
            (
                "Oi, aqui é a Maria de Fátima",
                "Maria de Lourdes",
                Some(First),
            ),
            (
                "Bom dia, aqui é o João da oficina",
                "João da Silva",
                Some(First),
            ),
            ("Olá, aqui é o Dr Paulo Souza", "Dr Paulo Lima", Some(First)),
            (
                "Bom dia, aqui é o João da Silva",
                "João da Silva",
                Some(Full),
            ),
            ("Oi, é a tia Rosa, tudo bem?", "Tia Rosa", Some(Whole)),
        ] {
            assert_eq!(best(text, contact), like, "{text} / {contact}");
        }
    }
}
