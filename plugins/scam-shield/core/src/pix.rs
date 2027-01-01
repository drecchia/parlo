//! Pix keys and payment codes.

use crate::words::{Sentence, has};

/// Takes the payment codes out of a text, since what they hold looks like links
/// and words. Says whether there was one: Pix "copy and paste", or the digits
/// of a bank slip.
pub fn take_codes(text: &str) -> (bool, String) {
    let mut rest = String::with_capacity(text.len());
    let mut found = false;
    for line in text.split_inclusive('\n') {
        match pix_code(line) {
            Some((start, end)) => {
                found = true;
                rest.push_str(&line[..start]);
                rest.push(' ');
                rest.push_str(&line[end..]);
            }
            None => rest.push_str(line),
        }
    }
    (found || has_slip(&rest), rest)
}

/// Where the code stands in a line. One that is not whole may be there to hide
/// the words after it, so it ends at the first space.
fn pix_code(line: &str) -> Option<(usize, usize)> {
    let lower = line.to_ascii_lowercase();
    let central_bank = lower.find("br.gov.bcb.pix")?;
    if let Some(start) = lower[..central_bank].rfind("000201")
        && let Some(length) = whole_code(&line[start..])
    {
        return Some((start, start + length));
    }
    let start = line[..central_bank]
        .rfind(char::is_whitespace)
        .map_or(0, |space| space + 1);
    let end = line[central_bank..]
        .find(char::is_whitespace)
        .map_or(line.len(), |length| central_bank + length);
    Some((start, end))
}

/// The length of the code a text begins with: fields of two digits for what it
/// is, two for its length, and then that many letters. Names of people and
/// cities in them have spaces. The last one is 63, the checksum.
fn whole_code(text: &str) -> Option<usize> {
    let mut rest = text;
    loop {
        let (field, after) = rest.split_at_checked(4)?;
        if !field.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let length: usize = field[2..].parse().ok()?;
        let end = after
            .char_indices()
            .map(|(at, _)| at)
            .chain([after.len()])
            .nth(length)?;
        rest = &after[end..];
        if field.starts_with("63") {
            return Some(text.len() - rest.len());
        }
    }
}

/// The 47 or 48 digits of a bank slip, with their dots and spaces.
fn has_slip(text: &str) -> bool {
    let apart = |char: char| !(char.is_ascii_digit() || matches!(char, '.' | ' ' | '-'));
    text.split(apart)
        .any(|run| matches!(digits(run).len(), 47 | 48))
}

fn digits(text: &str) -> Vec<u32> {
    text.chars().filter_map(|char| char.to_digit(10)).collect()
}

/// Whether the text gives a Pix key. Most keys are ordinary numbers and
/// addresses, so the text has to say that it is one.
pub fn has_key(text: &str, all: &[Sentence]) -> bool {
    all.iter().any(|sentence| has(sentence, "pix|chave"))
        && (text
            .split(|char: char| char.is_whitespace() || matches!(char, ',' | ';' | '(' | ')' | '*'))
            .map(|piece| piece.trim_matches([':', '.']))
            .any(|piece| is_mail(piece) || is_random(piece) || is_number(piece))
            || has_spaced_phone(text))
}

fn is_mail(piece: &str) -> bool {
    piece
        .split_once('@')
        .is_some_and(|(name, host)| !name.is_empty() && host.contains('.'))
}

/// `123e4567-e89b-12d3-a456-426614174000`
fn is_random(piece: &str) -> bool {
    let parts: Vec<&str> = piece.split('-').collect();
    parts.iter().map(|part| part.len()).eq([8, 4, 4, 4, 12])
        && parts
            .iter()
            .all(|part| part.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// A CPF, a CNPJ or a mobile phone, with or without their marks.
fn is_number(piece: &str) -> bool {
    let marks = |char: char| matches!(char, '.' | '-' | '/' | '+');
    if !piece
        .chars()
        .all(|char| char.is_ascii_digit() || marks(char))
    {
        return false;
    }
    let digits = digits(piece);
    match digits.len() {
        11 => is_cpf(&digits) || digits[2] == 9,
        13 => digits.starts_with(&[5, 5]) && digits[4] == 9,
        14 => is_cnpj(&digits),
        _ => false,
    }
}

/// `(11) 98765-4321`, `+55 11 98765 4321`
fn has_spaced_phone(text: &str) -> bool {
    let apart =
        |char: char| !(char.is_ascii_digit() || matches!(char, ' ' | '-' | '(' | ')' | '+'));
    text.split(apart).any(|run| {
        let digits = digits(run);
        let own = digits.strip_prefix(&[5, 5]).filter(|own| own.len() == 11);
        let own = own.unwrap_or(&digits);
        own.len() == 11 && own[2] == 9
    })
}

fn is_cpf(digits: &[u32]) -> bool {
    let check = |length: usize| {
        let weights = (2..=length as u32 + 1).rev();
        remainder(&digits[..length], weights)
    };
    digits.iter().any(|digit| *digit != digits[0])
        && check(9) == digits[9]
        && check(10) == digits[10]
}

fn is_cnpj(digits: &[u32]) -> bool {
    let weights = [6, 5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2];
    let check =
        |length: usize| remainder(&digits[..length], weights[13 - length..].iter().copied());
    digits.iter().any(|digit| *digit != 0) && check(12) == digits[12] && check(13) == digits[13]
}

fn remainder(digits: &[u32], weights: impl Iterator<Item = u32>) -> u32 {
    let sum: u32 = digits.iter().zip(weights).map(|(a, b)| a * b).sum();
    match sum % 11 {
        0 | 1 => 0,
        rest => 11 - rest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::words::sentences;

    /// The example of the Central Bank's manual.
    const CODE: &str = "00020126580014br.gov.bcb.pix0136123e4567-e12b-12d1-a456-4266554400005204000053039865802BR5913Fulano de Tal6008BRASILIA62070503***63041D3D";

    fn key(text: &str) -> bool {
        has_key(text, &sentences(text))
    }

    #[test]
    fn a_code_is_taken_out_whole() {
        let (found, rest) = take_codes(&format!("Pague aqui:\n{CODE} obrigado\nTchau"));
        assert!(found);
        assert_eq!(rest, "Pague aqui:\n  obrigado\nTchau");
        // Cut short, and one that holds an address.
        let (found, rest) =
            take_codes("00020101021226850014BR.GOV.BCB.PIX2563pix.example.com/qr/v2/9d3");
        assert!(found);
        assert_eq!(rest, " ");
        // The checksum is missing its end, next to a letter of two bytes.
        assert!(take_codes("br.gov.bcb.pix6304abcé").0);
    }

    #[test]
    fn a_bank_slip_is_known_by_its_digits() {
        assert!(take_codes("23793.38128 60007.827136 95000.063305 9 84660000012345").0);
        assert!(!take_codes("Protocolo 2379338128600078271369").0);
    }

    #[test]
    fn a_key_is_one_only_where_the_text_says_so() {
        for text in [
            "chave pix: 529.982.247-25",
            "Pix 11144477735",
            "pix cnpj 11.222.333/0001-81",
            "minha chave é ana@example.com.",
            "Pix: (11) 98765-4321",
            "pix +55 11 98765 4321",
            "chave 123e4567-e12b-12d1-a456-426655440000",
        ] {
            assert!(key(text), "{text}");
        }
        for text in [
            "Me liga: (11) 98765-4321",
            "ana@example.com",
            "o pix caiu, pedido 12345678901",
            "o pix caiu, pedido 11144477736",
            "o pix caiu, pedido 11144477725",
            "qual a sua chave pix?",
        ] {
            assert!(!key(text), "{text}");
        }
    }
}
