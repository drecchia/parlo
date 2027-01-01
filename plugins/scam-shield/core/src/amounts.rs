//! How much money a text names.

use crate::words::{Sentence, fold, has_any};

/// What a parent asks another for, or a neighbour, in any of the currencies.
const SMALL: f64 = 150.0;

/// Sums in words. "Mil desculpas" is none.
const IN_WORDS: &[&str] = &[
    "cem|duzentos|trezentos|quatrocentos|quinhentos|seiscentos|setecentos|oitocentos|novecentos",
    "mil +e|reais|pila|conto|contos|no|pra|para|pix|#",
    "mil .",
    "passa|passar|manda|mandar|empresta|emprestar|faz +mil",
    "hundred|thousand",
];

/// Whether the text names a sum and every one it names is small. Any other
/// number that may be a sum counts as one that is not, and so does one in words.
pub fn is_small(text: &str, all: &[Sentence]) -> bool {
    !all.iter().any(|sentence| has_any(sentence, IN_WORDS)) && in_numbers(text)
}

fn in_numbers(text: &str) -> bool {
    let mut named = false;
    let mut before = "";
    let mut rest = text;
    while let Some(at) = rest.find(|char: char| char.is_ascii_digit()) {
        let number = &rest[at..];
        let length = number
            .find(|char: char| !(char.is_ascii_digit() || matches!(char, '.' | ',' | '-' | '/')))
            .unwrap_or(number.len());
        let (number, after) = number.split_at(length);
        before = match at {
            0 => before,
            _ => rest[..at].trim_end(),
        };
        let after_it = after.trim_start().to_lowercase();
        if starts_with(
            &after_it,
            &["mil", "k", "milhao", "milhoes", "thousand", "grand"],
        ) {
            return false;
        }
        let money = before.ends_with(['$', '£', '€'])
            || starts_with(
                &after_it,
                &[
                    "reais", "real", "conto", "contos", "pila", "pounds", "quid", "dollars",
                    "bucks", "euros",
                ],
            );
        // A phone, a CPF, a link's.
        let key = number.bytes().filter(u8::is_ascii_digit).count() >= 7;
        if value(number) > SMALL && (money || !key) {
            return false;
        }
        // "São 20 no pix", and not "até 18h".
        let said = matches!(
            fold(
                before
                    .rsplit(char::is_whitespace)
                    .next()
                    .unwrap_or_default()
            )
            .as_str(),
            "e" | "sao" | "de" | "da" | "deu" | "fica" | "ficou" | "custa" | "is" | "its" | "for"
        );
        let counts_time = starts_with(
            &after_it,
            &[
                "h", "hs", "horas", "min", "minutos", "dias", "hours", "minutes", "days",
            ],
        );
        named |= money || (said && !key && !counts_time);
        rest = after;
    }
    named
}

fn starts_with(text: &str, words: &[&str]) -> bool {
    let word = text.split(|char: char| !char.is_alphanumeric()).next();
    word.is_some_and(|word| words.contains(&word))
}

/// `1.500,00`, `1,500.00` and `15,50`: two digits at the end are cents.
fn value(number: &str) -> f64 {
    let number = number.trim_end_matches(|char: char| !char.is_ascii_digit());
    let digits: String = number.chars().filter(char::is_ascii_digit).collect();
    let value: f64 = digits.parse().unwrap_or(f64::MAX);
    let cents = number.len() > 3 && number[..number.len() - 2].ends_with([',', '.']);
    if cents { value / 100.0 } else { value }
}

#[cfg(test)]
mod tests {
    use crate::words::sentences;

    fn is_small(text: &str) -> bool {
        super::is_small(text, &sentences(text))
    }

    #[test]
    fn a_sum_is_small_only_when_all_of_it_is() {
        for text in [
            "são 20 reais",
            "mil desculpas, são 20 reais",
            "R$ 25,00 até 18h",
            "me passa R$15",
            "£9.99",
            "me faz um pix de 20",
            "a mensalidade é 120, pode ser até sexta?",
            "20 reais, pix 123.456.789-09 ou 11 98765-4321",
        ] {
            assert!(is_small(text), "{text}");
        }
        for text in [
            "",
            "me faz um pix urgente, apto 12",
            "preciso disso antes de 18 horas",
            "R$ 1.500",
            "R$ 1.500,00",
            "$1,500.00",
            "900 reais",
            "5 mil reais",
            "são 20 reais de taxa e 900 pra mim",
            "20 reais + 5 mil",
            "um pix de mil e duzentos, são 20 reais de tarifa",
            "quinhentos, e 20 reais de taxa",
            "me passa mil, são 20 reais de taxa",
        ] {
            assert!(!is_small(text), "{text}");
        }
    }
}
