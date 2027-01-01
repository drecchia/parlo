//! Which numbers of a message its explanation lost. A model may drop or change
//! one, and the reader would not see it.
//!
//! Whole values are compared, so that `5` is not found in `0.5` and `10:00` not
//! in `10:45`. What can be read in two ways counts as either, as in "1.500
//! people", but not where the wrong one does harm: a dose, a date or the number
//! of a clause then has to be written as it was, or it is listed.

use std::collections::HashSet;

/// Numbers that are listed at most.
const MAX_LISTED: usize = 10;
/// Characters of one.
const MAX_LENGTH: usize = 40;
/// From this many digits on, what is no amount is an identifier, such as a
/// phone number: only its digits count.
const IDENTIFIER: usize = 8;

/// After a number, what makes it a dose: without accents, and without the `s` of
/// a plural.
const DOSES: [&str; 31] = [
    "mg",
    "mcg",
    "µg",
    "μg",
    "ug",
    "g",
    "kg",
    "ml",
    "l",
    "ui",
    "iu",
    "u",
    "unid",
    "unit",
    "unidade",
    "milligram",
    "miligrama",
    "microgram",
    "micrograma",
    "gram",
    "grama",
    "kilo",
    "kilogram",
    "quilo",
    "quilograma",
    "milliliter",
    "millilitre",
    "mililitro",
    "liter",
    "litre",
    "litro",
];
/// After a number, what makes it money.
const MONEY: [&str; 13] = [
    "€", "$", "£", "eur", "usd", "brl", "chf", "euro", "euros", "real", "reais", "dollars",
    "dólares",
];

/// What the words around a number say that it is.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Dose,
    Money,
    /// It follows a word, as in "clause 3.10".
    Named,
    Plain,
}

/// The numbers of `original` that `explanation` does not have as often, as
/// they are written in the message. Not seen: numbers that changed places, and
/// numbers in words.
pub fn missing(original: &str, explanation: &str) -> Vec<String> {
    let mut said = numbers(explanation);
    let mut wanted: Vec<_> = numbers(original).into_iter().enumerate().collect();
    // What can be read in one way only chooses first.
    wanted.sort_by_key(|(_, number)| (number.readings.len(), number.parts.len()));
    let mut seen = HashSet::new();
    let mut lost = Vec::new();
    for (place, number) in wanted {
        if !take(&mut said, &number) && seen.insert(number.written.clone()) {
            lost.push((place, number.written));
            if lost.len() > MAX_LISTED {
                break;
            }
        }
    }
    lost.sort_unstable();
    let more = lost.len() > MAX_LISTED;
    lost.truncate(MAX_LISTED);
    let shorten = |(_, mut number): (usize, String)| {
        // Only ASCII is in it.
        if number.len() > MAX_LENGTH {
            number.truncate(MAX_LENGTH);
            number.push('…');
        }
        number
    };
    let mut listed: Vec<String> = lost.into_iter().map(shorten).collect();
    if more {
        listed.push("…".to_owned());
    }
    listed
}

#[derive(Clone)]
struct Number {
    written: String,
    /// The values it can stand for, each written in one way.
    readings: Vec<String>,
    /// The numbers it may be instead, as in "room 10 500 people".
    parts: Vec<Number>,
    start: usize,
    end: usize,
}

impl Number {
    fn is(&self, other: &Self) -> bool {
        self.readings
            .iter()
            .any(|reading| other.readings.contains(reading))
    }

    fn is_digits(&self) -> bool {
        self.written.bytes().all(|byte| byte.is_ascii_digit())
    }
}

/// Takes the number out of those that were said. False when it is not there.
fn take(said: &mut Vec<Number>, number: &Number) -> bool {
    let whole = (0..said.len())
        .filter(|at| said[*at].is(number))
        .min_by_key(|at| said[*at].readings.len());
    if let Some(at) = whole {
        said.remove(at);
        return true;
    }
    let within = said.iter().enumerate().find_map(|(at, one)| {
        let part = one.parts.iter().position(|part| part.is(number))?;
        Some((at, part))
    });
    if let Some((at, part)) = within {
        let mut parts = said.remove(at).parts;
        parts.remove(part);
        said.extend(parts);
        return true;
    }
    if number.parts.is_empty() {
        return false;
    }
    let mut left = said.clone();
    let all = number.parts.iter().all(|part| take(&mut left, part));
    if all {
        *said = left;
    }
    all
}

fn numbers(text: &str) -> Vec<Number> {
    let text: Vec<char> = text.chars().map(plain).collect();
    let markers = list_markers(&text);
    let bullets = bullets(&text);
    let mut single = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if text[at].is_ascii_digit() {
            let number = number_at(&text, at, &bullets);
            at = number.end;
            if !markers.contains(&number.start) {
                single.push(number);
            }
        } else {
            at += 1;
        }
    }
    joined(&text, &single)
}

/// The digits of other scripts as ASCII, and one sign for those that look or
/// mean the same.
fn plain(character: char) -> char {
    const ZEROS: [u32; 4] = [0x0660, 0x06F0, 0x0966, 0xFF10];
    match character {
        '\u{a0}' | '\u{202f}' | '\u{2009}' => ' ',
        '−' | '–' => '-',
        '’' => '\'',
        '٫' => '.',
        '٬' => ',',
        _ => {
            let code = u32::from(character);
            let zero = ZEROS
                .iter()
                .find(|zero| (**zero..**zero + 10).contains(&code));
            zero.and_then(|zero| char::from_digit(code - zero, 10))
                .unwrap_or(character)
        }
    }
}

fn digits_at(text: &[char], at: usize) -> usize {
    let digits = text[at.min(text.len())..].iter();
    digits.take_while(|c| c.is_ascii_digit()).count()
}

/// The number that begins with the digit at `at`.
fn number_at(text: &[char], at: usize, bullets: &HashSet<usize>) -> Number {
    let mut end = at + digits_at(text, at);
    while let Some(sign) = text.get(end) {
        let next = digits_at(text, end + 1);
        // An apostrophe goes before three digits only: 5'10 is a height.
        if next == 0 || !".,:/-'".contains(*sign) || (*sign == '\'' && next != 3) {
            break;
        }
        end += 1 + next;
    }
    let mut body: String = text[at..end].iter().collect();
    if let Some(first) = body.find('-').filter(|_| !holds_together(&body)) {
        body.truncate(first);
        end = at + first;
    }
    let before = |back: usize| at.checked_sub(back).map(|at| text[at]);
    let free = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != ')');
    let mut start = at;
    let readings = if let Some((time, after)) = time_at(text, &body, end) {
        end = after;
        time
    } else if matches!(before(1), Some('.' | ','))
        && before(2).is_none_or(|c| c == ' ' || c == '\n')
        && body.bytes().all(|byte| byte.is_ascii_digit())
    {
        // .5 is 0.5
        start -= 1;
        amount(&format!("0.{body}"), Kind::Plain)
    } else {
        let readings = readings(&body, kind(text, at, end));
        let is_bullet = bullets.contains(&at.saturating_sub(1)) && !word_after(text, end, "°");
        if before(1) == Some('-') && free(before(2)) && !is_bullet {
            start -= 1;
            readings.iter().map(|one| format!("-{one}")).collect()
        } else {
            readings
        }
    };
    Number {
        written: text[start..end].iter().collect(),
        readings,
        parts: Vec::new(),
        start,
        end,
    }
}

fn kind(text: &[char], start: usize, end: usize) -> Kind {
    let mut before = text[..start].iter().rev().copied().peekable();
    let spaced = before.next_if_eq(&' ').is_some();
    let sign = before.peek().copied();
    if is_dose(text, end) {
        Kind::Dose
    } else if sign.is_some_and(|c| "$€£¥₹".contains(c))
        || MONEY.iter().any(|word| word_after(text, end, word))
    {
        Kind::Money
    } else if spaced && sign.is_some_and(char::is_alphabetic) {
        Kind::Named
    } else {
        Kind::Plain
    }
}

/// Also joined to it, as in "500-mg tablets".
fn is_dose(text: &[char], end: usize) -> bool {
    let start = end + usize::from(matches!(text.get(end), Some(' ' | '-')));
    let letters = text[start..].iter().flat_map(|c| c.to_lowercase());
    let word: String = letters
        .take_while(|c| c.is_alphanumeric())
        .map(|c| match c {
            'á' | 'â' | 'ã' => 'a',
            'é' | 'ê' => 'e',
            'í' => 'i',
            'ó' | 'ô' => 'o',
            'ú' => 'u',
            c => c,
        })
        .collect();
    DOSES.contains(&word.strip_suffix('s').unwrap_or(&word))
}

/// Whether the whole word comes next, with a space before it or not.
fn word_after(text: &[char], end: usize, word: &str) -> bool {
    let start = end + usize::from(text.get(end) == Some(&' '));
    let mut rest = text[start..].iter().flat_map(|c| c.to_lowercase());
    let is_word = word.chars().all(|c| rest.next() == Some(c));
    let is_sign = !word.starts_with(char::is_alphabetic);
    is_word && (is_sign || rest.next().is_none_or(|c| !c.is_alphanumeric()))
}

/// Whether a hyphen is part of one number, as in a date or an identifier, and
/// does not stand between two, as in "2-3 days" or "2020-2024".
fn holds_together(body: &str) -> bool {
    if date(body).is_some() {
        return true;
    }
    let Some((left, right)) = body.rsplit_once('-') else {
        return true;
    };
    let digits = body.bytes().filter(u8::is_ascii_digit).count();
    let year = |part: &str| part.len() == 4 && (part.starts_with("19") || part.starts_with("20"));
    digits >= IDENTIFIER
        && !body.contains([':', ','])
        && right.bytes().all(|byte| byte.is_ascii_digit())
        && !(year(left) && year(right))
}

/// An hour that ends in `h`, `am` or `pm`, such as `10h30`, and where it ends.
fn time_at(text: &[char], body: &str, end: usize) -> Option<(Vec<String>, usize)> {
    let mut parts = body.split(':');
    let hour: u32 = parts.next().filter(|hour| hour.len() <= 2)?.parse().ok()?;
    let minute = match parts.next() {
        Some(minute) => Some(minute.parse().ok()?),
        None => None,
    };
    if parts.next().is_some() {
        return None;
    }
    let letter = |at: usize| text.get(at).map(char::to_ascii_lowercase);
    let word_ends = |at: usize| letter(at).is_none_or(|c| !c.is_alphanumeric());
    if minute.is_none() && letter(end) == Some('h') {
        if digits_at(text, end + 1) == 2 {
            let minutes: String = text[end + 1..end + 3].iter().collect();
            return Some((time(hour, minutes.parse().ok()?), end + 3));
        }
        return word_ends(end + 1).then(|| (time(hour, 0), end + 1));
    }
    let mut at = end + usize::from(letter(end) == Some(' '));
    let half = letter(at).filter(|c| matches!(c, 'a' | 'p'))?;
    at += 1 + usize::from(letter(at + 1) == Some('.'));
    if letter(at) != Some('m') || !word_ends(at + 1) || !(1..=12).contains(&hour) {
        return None;
    }
    at += 1;
    if text[at - 2] == '.' && letter(at) == Some('.') {
        at += 1;
    }
    let minute = minute.unwrap_or(0);
    let readings = match half {
        'a' if hour < 12 => time(hour, minute),
        // Not the bare hour: "10" in place of "10 pm" says something else.
        'a' => vec![format!("0:{minute}")],
        _ => vec![format!("{}:{minute}", hour % 12 + 12)],
    };
    Some((readings, at))
}

/// A whole hour may be written as a plain number.
fn time(hour: u32, minute: u32) -> Vec<String> {
    let mut readings = vec![format!("{hour}:{minute}")];
    if minute == 0 {
        readings.push(hour.to_string());
    }
    readings
}

/// What a number may mean: a date, a time, an identifier or an amount.
fn readings(body: &str, kind: Kind) -> Vec<String> {
    if let Some(dates) = date(body) {
        return dates;
    }
    let parts: Option<Vec<u32>> = body.split(':').map(|part| part.parse().ok()).collect();
    if let Some([hour, minute] | [hour, minute, 0]) = parts.as_deref() {
        return time(*hour, *minute);
    }
    let amounts = amount(body, kind);
    let digits: String = body.chars().filter(char::is_ascii_digit).collect();
    if !amounts.is_empty() {
        amounts
    } else if digits.len() >= IDENTIFIER && !body.contains(':') {
        amount(&digits, Kind::Plain)
    } else {
        // Such as 12/8 or 1.2.3
        let parts = body.split_inclusive(|c: char| !c.is_ascii_digit());
        vec![parts.map(without_zeros).collect()]
    }
}

/// Day, month and year in the order they are written. One that begins with the
/// year is found in another order only when its day cannot be a month: 2026-05-04
/// as 04/05/2026 is another day to half of the readers.
fn date(body: &str) -> Option<Vec<String>> {
    let sign = body.chars().find(|c| !c.is_ascii_digit())?;
    if !"/-.".contains(sign) {
        return None;
    }
    let parts: Vec<&str> = body.split(sign).collect();
    let &[first, second, third] = parts.as_slice() else {
        return None;
    };
    let short =
        |part: &str| part.len() <= 2 && part.parse().is_ok_and(|n: u32| (1..=31).contains(&n));
    let day =
        |a: &str, b: &str, year: &str| format!("{}/{}/{year}", without_zeros(a), without_zeros(b));
    let is_year = |part: &str| part.len() == 4 && part.parse::<u32>().is_ok();
    if is_year(first) && short(second) && short(third) {
        let may_be_month = third.parse().is_ok_and(|n: u32| n <= 12);
        return Some(
            if may_be_month && without_zeros(second) != without_zeros(third) {
                vec![format!(
                    "{first}-{}-{}",
                    without_zeros(second),
                    without_zeros(third)
                )]
            } else {
                vec![day(third, second, first), day(second, third, first)]
            },
        );
    }
    if !short(first) || !short(second) {
        return None;
    }
    if is_year(third) {
        return Some(vec![day(first, second, third)]);
    }
    let short_year = third.len() == 2 && third.parse::<u32>().is_ok();
    short_year.then(|| {
        ["19", "20"]
            .map(|century| day(first, second, &format!("{century}{third}")))
            .into()
    })
}

/// The values of an amount, with a dot for the decimals and none of the zeros
/// that say nothing. Empty when it is no amount.
fn amount(body: &str, kind: Kind) -> Vec<String> {
    let signs: Vec<char> = body.chars().filter(|c| !c.is_ascii_digit()).collect();
    let runs: Vec<&str> = body.split(|c: char| !c.is_ascii_digit()).collect();
    if signs.iter().any(|sign| !"., '".contains(*sign)) {
        return Vec::new();
    }
    let same = |signs: &[char]| signs.windows(2).all(|two| two[0] == two[1]);
    let value = |whole: &[&str], decimals: &str| {
        let whole = without_zeros(&whole.concat());
        match decimals.trim_end_matches('0') {
            "" => whole,
            decimals => format!("{whole}.{decimals}"),
        }
    };
    let as_written = || vec![format!("as {body}")];
    let thousands = (same(&signs) && is_grouped(&runs)).then(|| value(&runs, ""));
    let mut fraction = None;
    if let (Some((sign, others)), Some((decimals, whole))) = (signs.split_last(), runs.split_last())
        && matches!(sign, '.' | ',')
        && !others.contains(sign)
        && same(others)
        && is_grouped(whole)
    {
        fraction = Some(value(whole, decimals));
    }
    match (thousands, fraction) {
        // Nobody can tell which, and one is a thousand times the other.
        (Some(_), Some(_)) if kind == Kind::Dose => as_written(),
        // Money has no three decimals, and `000` would say nothing as decimals.
        (Some(thousands), Some(_)) if kind == Kind::Money || body.ends_with("000") => {
            vec![thousands]
        }
        // Clause 3.10 is not clause 3.1.
        (None, Some(_)) if kind == Kind::Named && body.ends_with('0') && !body.contains(',') => {
            as_written()
        }
        (thousands, fraction) => thousands.into_iter().chain(fraction).collect(),
    }
}

/// One stretch of digits, or groups of three, the middle ones of two in India.
fn is_grouped(runs: &[&str]) -> bool {
    match runs {
        [] => false,
        [_] => true,
        [first, middle @ .., last] => {
            let all = |length| middle.iter().all(|run| run.len() == length);
            !first.starts_with('0')
                && last.len() == 3
                && ((first.len() <= 3 && all(3)) || (first.len() <= 2 && all(2)))
        }
    }
}

/// From three digits on, a zero in front belongs to a code.
fn without_zeros(number: &str) -> String {
    if number.bytes().filter(u8::is_ascii_digit).count() >= 3 {
        return number.to_owned();
    }
    let rest = number.trim_start_matches('0');
    if rest.starts_with(|c: char| c.is_ascii_digit()) {
        rest.to_owned()
    } else if number.starts_with('0') {
        format!("0{rest}")
    } else {
        rest.to_owned()
    }
}

/// Puts together what spaces divide: a phone number, or an amount such as
/// `1 250,00`. It can still be several numbers, so it keeps them.
fn joined(text: &[char], single: &[Number]) -> Vec<Number> {
    let mut numbers = Vec::new();
    let mut at = 0;
    while at < single.len() {
        let rest = &single[at..];
        let (many, readings) = phone(text, rest)
            .or_else(|| spaced_amount(text, rest))
            .unwrap_or((1, Vec::new()));
        let mut number = single[at].clone();
        if many > 1 {
            let last = &rest[many - 1];
            let opens = number.start > 0 && matches!(text[number.start - 1], '(' | '+');
            number.start -= usize::from(opens);
            number.end = last.end;
            number.written = text[number.start..number.end].iter().collect();
            number.readings = readings;
            number.parts = rest[..many].to_vec();
        }
        numbers.push(number);
        at += many;
    }
    numbers
}

/// How many of the numbers, from the first, are one of 8 to 15 digits.
fn phone(text: &[char], rest: &[Number]) -> Option<(usize, Vec<String>)> {
    let fits = |number: &Number| {
        let written = number.written.as_bytes();
        written[0] != b'-'
            && !is_dose(text, number.end)
            && written
                .iter()
                .all(|byte| byte.is_ascii_digit() || *byte == b'-')
    };
    let mut digits = String::new();
    let mut many = 0;
    for number in rest.iter().take_while(|number| fits(number)) {
        if many > 0 {
            let between = &text[rest[many - 1].end..number.start];
            if between.len() > 3 || !between.iter().all(|c| " ()-".contains(*c)) {
                break;
            }
        }
        let more = number.written.bytes().filter(u8::is_ascii_digit).count();
        if digits.len() + more > 15 {
            break;
        }
        digits.extend(number.written.chars().filter(char::is_ascii_digit));
        many += 1;
    }
    (many > 1 && digits.len() >= IDENTIFIER).then(|| (many, amount(&digits, Kind::Plain)))
}

/// Not before a dose: "2 500 mg" is two of 500.
fn spaced_amount(text: &[char], rest: &[Number]) -> Option<(usize, Vec<String>)> {
    let (first, others) = rest.split_first()?;
    let mut written = first.written.clone();
    let mut many = 1;
    let mut last = first;
    for number in others {
        let goes_on = last.is_digits()
            && text[last.end..number.start] == [' ']
            && digits_at(text, number.start) == 3
            && !is_dose(text, number.end)
            && !amount(&format!("{written} {}", number.written), Kind::Plain).is_empty();
        if !goes_on {
            break;
        }
        written = format!("{written} {}", number.written);
        many += 1;
        last = number;
    }
    (many > 1).then(|| (many, amount(&written, Kind::Plain)))
}

/// The hyphens that begin a line, when more than one line begins so: they are
/// no minus signs.
fn bullets(text: &[char]) -> HashSet<usize> {
    let mut bullets = HashSet::new();
    let mut line_start = true;
    for (at, character) in text.iter().enumerate() {
        if line_start && *character == '-' {
            bullets.insert(at);
        }
        line_start = *character == '\n' || (line_start && character.is_whitespace());
    }
    if bullets.len() < 2 {
        bullets.clear();
    }
    bullets
}

/// Whether what follows a number at the start of a line makes it the number of
/// an item: `1.`, `1)`, `1-`, `1 -`, `1º` or the sign of a key, bold or not.
fn counts_an_item(after: &[char]) -> bool {
    let bold = after.iter().take_while(|c| **c == '*').count();
    let no_digit = |c: Option<&char>| c.is_none_or(|c| !c.is_ascii_digit());
    match &after[bold..] {
        ['º' | 'ª' | '\u{fe0f}' | '\u{20e3}', ..] => true,
        ['.' | ')' | '-', rest @ ..] => no_digit(rest.first()),
        [' ', '-', ' ', ..] => true,
        _ => false,
    }
}

/// Where the numbers begin that only count the items of a list, when the next
/// ones follow: at the start of a line, or `1)` anywhere.
fn list_markers(text: &[char]) -> HashSet<usize> {
    let mut markers = HashSet::new();
    let mut list: Vec<usize> = Vec::new();
    let (mut line_start, mut open) = (true, 0_u32);
    let mut at = 0;
    while at < text.len() {
        let length = digits_at(text, at);
        if length > 0 {
            let value: String = text[at..at + length].iter().take(3).collect();
            let value: usize = value.parse().unwrap_or(0);
            let after = &text[at + length..];
            let inside = open == 0
                && at > 0
                && text[at - 1].is_whitespace()
                && after.first() == Some(&')')
                && after.get(1).is_none_or(|c| c.is_whitespace());
            let marks = inside || (line_start && counts_an_item(after));
            if marks && (value == list.len() + 1 || value == 1) {
                if value == 1 {
                    list.clear();
                }
                list.push(at);
                if value == 2 {
                    markers.extend(&list);
                }
                markers.extend(list.last().filter(|_| value > 2));
            }
            at += length;
            line_start = false;
            continue;
        }
        match text[at] {
            '\n' => (line_start, open) = (true, 0),
            '(' => open += 1,
            ')' => open = open.saturating_sub(1),
            c if !c.is_whitespace() && !"*_>#".contains(c) => line_start = false,
            _ => {}
        }
        at += 1;
    }
    markers
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same value written another way is not lost.
    #[test]
    fn what_is_kept_is_not_listed() {
        for (original, explanation) in [
            ("no numbers", "none"),
            ("R$ 1.500,00", "1500 reais"),
            ("$1,500.50", "1.500,50"),
            ("1.234.567", "1234567"),
            ("1.250,00", "1250"),
            ("1250", "1.250,00"),
            ("R$1.250,00", "R$ 1 250,00"),
            ("Pay 1 250,00 € by then", "1250 €"),
            ("1\u{a0}250,00 €", "1.250,00 €"),
            ("1'250 CHF", "1250 CHF"),
            ("₹1,50,000", "₹150000"),
            ("₹1,50,000", "₹150,000"),
            ("R$ 1.5 milhão", "R$ 1,5 milhão"),
            ("2,5 mg", "2.5 mg"),
            ("2,50", "2,5"),
            ("2.5", "2.50"),
            ("0,500 kg", "0,5 kg"),
            (".5 mg", "0,5 mg"),
            ("1.0", "1"),
            ("from -5 to 3 °C", "between -5 and 3 °C"),
            ("2026.", "2026"),
            ("١٬٢٥٠", "1250"),
            ("１２５０", "1250"),
            ("٣ حبات", "3 comprimidos"),
            ("05/04/2026", "5/4/2026"),
            ("10/05/26", "10/05/2026"),
            ("2026-04-25", "25.04.2026"),
            ("2026-04-25", "04/25/2026"),
            ("2026-04-05", "2026-4-5"),
            ("R$ 2.000", "R$ 2000"),
            ("2,000 people", "2000 people"),
            ("about 1.500 people", "1500 people"),
            ("It costs $2.50", "$2.5"),
            ("2.50 mg", "2.5 mg"),
            ("clause 3.10", "clause 3.10"),
            ("PIN 0042", "PIN 0042"),
            ("day 05", "day 5"),
            ("2 500 mg tablets", "2 tablets of 500 mg"),
            ("2 500-mg tablets", "2 tablets of 500 milligrams"),
            ("1 500 gramophones", "1500 gramophones"),
            ("Pay 1 250 € now", "1250 €"),
            ("1- Sign it\n2- Send it\n3- Wait", "Sign, send, wait"),
            ("1 - Assine\n2 - Envie", "Assine e envie"),
            ("1.Assine\n2.Envie", "Assine e envie"),
            ("*1.* Assine\n*2.* Envie", "Assine e envie"),
            ("*1*. Assine\n*2*. Envie", "Assine e envie"),
            ("1️⃣ Assine\n2️⃣ Envie", "Assine e envie"),
            ("1º Assine\n2º Envie", "Assine e envie"),
            ("-2 kg de arroz\n-3 leites", "2 kg de arroz e 3 leites"),
            ("at 10:00", "at 10"),
            ("10h", "10:00"),
            ("10:30.", "10h30"),
            ("14:00", "2 pm"),
            ("2:30 p.m.", "14h30"),
            ("24h", "24 horas"),
            ("+55 11 98765-4321", "+5511987654321"),
            ("(11) 98765-4321", "11987654321"),
            ("(11) 98765-4321", "(11) 98765 4321"),
            ("800 123 4567", "8001234567"),
            ("CPF 123.456.789-09", "12345678909"),
            ("12.345.678/0001-90", "12345678/0001-90"),
            ("1) Sign it. 2) Send it. 3) Wait.", "Sign, send and wait."),
            ("1. Sign it.\n2. Send it.", "Sign and send."),
            ("2-3 days, 2020-2024", "2 to 3 days, from 2020 to 2024"),
            ("1.500-2.000 people", "1500 to 2000 people"),
            ("room 10 500 people", "500 people in room 10"),
        ] {
            let listed = missing(original, explanation);
            assert!(listed.is_empty(), "{original} | {explanation}: {listed:?}");
        }
    }

    #[test]
    fn what_is_lost_or_changed_is_listed_as_it_was_written() {
        for (original, explanation, lost) in [
            (
                "Take 5 mg twice a day",
                "Take 0.5 mg twice a day",
                &["5"][..],
            ),
            ("Take .5 mg", "Take 5 mg", &[".5"]),
            ("Take 2 mg", "Take 2.5 mg", &["2"]),
            ("take 10 mg", "take 100 mg", &["10"]),
            ("Pay R$ 50,00", "Pay R$ 50,99", &["50,00"]),
            ("R$ 75,50", "R$ 50,75", &["75,50"]),
            ("R$ 1.500,75", "R$ 1.500", &["1.500,75"]),
            ("1 250,75 €", "1250 €", &["1 250,75"]),
            ("1.500", "1 and 500", &["1.500"]),
            ("Keep it at -5 °C", "Keep it at 5 °C", &["-5"]),
            ("0 alcohol", "no alcohol", &["0"]),
            ("at 10:00", "at 10:45", &["10:00"]),
            ("10:30", "at 10", &["10:30"]),
            ("at 10:00", "at 10 pm", &["10:00"]),
            ("Meet at 00:00", "Meet at noon", &["00:00"]),
            ("Due 05/04/2026", "Due 04/05/2026", &["05/04/2026"]),
            ("due 05/04/2026", "due in April 2026", &["05/04/2026"]),
            ("due 05/04/1926", "due 05/04/2026", &["05/04/1926"]),
            ("Pay 10 by 10/05", "Pay by 10/05", &["10"]),
            ("2 pills, 2 times", "2 pills twice", &["2"]),
            ("7, 7 and 8", "", &["7", "8"]),
            ("CPF 123.456.789-00", "123.456.789-01", &["123.456.789-00"]),
            (
                "Call (11) 98765-4321",
                "Call (11) 4321-98765",
                &["(11) 98765-4321"],
            ),
            (
                "Take 2 500 mg tablets a day",
                "Take 2500 mg a day",
                &["2", "500"],
            ),
            ("Tome 1 500 mg", "Tome 1500 mg", &["1", "500"]),
            ("Tome 2 500mg", "Tome 2500mg", &["2", "500"]),
            ("2 500-mg tablets", "2500 mg", &["2", "500"]),
            ("2 500 milligram tablets", "2500 milligrams", &["2", "500"]),
            ("2 500 miligramas", "2500 miligramas", &["2", "500"]),
            ("2 500 Mililítros", "2500 mililitros", &["2", "500"]),
            ("2 500 micrograms", "2500 mcg", &["2", "500"]),
            ("2 500 quilos", "2500 quilos", &["2", "500"]),
            ("2 500 litres", "2500 litres", &["2", "500"]),
            ("2 500 unidades", "2500 unidades", &["2", "500"]),
            ("1.500 miligramas", "1,5 miligramas", &["1.500"]),
            ("on 10 2026 take 2 500 mg", "10 2026 2500 mg", &["2", "500"]),
            // One and a half, or a thousand times more: nobody can tell.
            ("1.500 mg", "1.5 mg", &["1.500"]),
            ("use 1,500 kg", "use 1500 kg", &["1,500"]),
            ("1.000 mcg", "1 mcg", &["1.000"]),
            ("clause 3.10", "clause 3.1", &["3.10"]),
            ("cláusula 2.10", "cláusula 2.1", &["2.10"]),
            ("Your code is 048213", "code 48213", &["048213"]),
            ("PIN 0042", "PIN 42", &["0042"]),
            ("0800 123 4567", "800 123 4567", &["0800 123 4567"]),
            ("2026-05-04", "05/04/2026", &["2026-05-04"]),
            ("2026-05-04", "04/05/2026", &["2026-05-04"]),
            ("$5,000", "$5", &["5,000"]),
            ("R$ 2.000", "R$ 2", &["2.000"]),
            ("$1.500", "$1.5", &["1.500"]),
            ("1.500 reais", "1,5 reais", &["1.500"]),
            // Neither of these counts the items of a list.
            ("1-2 days\n2-3 pills", "", &["1", "2", "3"]),
            ("1.5 mg\n2.5 mg", "", &["1.5", "2.5"]),
            ("-5 °C\n-3 °C", "5 °C, 3 °C", &["-5", "-3"]),
            // No list, but a reference and a dose.
            ("see (note 3) and 4)", "see", &["3", "4"]),
            // The markers of the explanation stand for no number.
            ("Take 2 mg", "1) Take it. 2) Rest.", &["2"]),
        ] {
            assert_eq!(
                missing(original, explanation),
                lost,
                "{original} | {explanation}"
            );
        }
    }

    /// What the README says is not seen. Seeing one of them would be better.
    #[test]
    fn what_is_known_not_to_be_seen() {
        for (original, explanation) in [
            ("2 pills every 8 hours", "8 pills every 2 hours"),
            ("about 1.500 people", "1.5 people"),
            ("room 10 500 people", "10500 people"),
            ("cláusula 2,10", "cláusula 2,1"),
            ("-5 apples\n-3 pears", "5 apples, 3 pears"),
            ("Take two pills", "Take three pills"),
            ("Take 50 mg", "Take 50 mg, never over 4000 mg a day"),
        ] {
            assert!(missing(original, explanation).is_empty(), "{original}");
        }
    }

    /// What the README says is listed for nothing.
    #[test]
    fn what_is_known_to_be_listed_for_nothing() {
        for (original, explanation) in [
            ("2-4 pm", "2 pm to 4 pm"),
            ("1234 5678 9012 3456", "1234567890123456"),
            ("555-1234", "5551234"),
            ("1.500 mg", "1500 mg"),
            ("10.000", "10 mil"),
        ] {
            assert!(!missing(original, explanation).is_empty(), "{original}");
        }
    }

    #[test]
    fn a_long_list_and_a_long_number_are_cut() {
        let many: Vec<String> = (100..150).map(|number| number.to_string()).collect();
        let listed = missing(&many.join(" and "), "");
        assert_eq!(listed.len(), MAX_LISTED + 1);
        assert_eq!(listed.last().unwrap(), "…");
        let long = missing(&"9".repeat(500), "");
        assert_eq!(long[0].chars().count(), MAX_LENGTH + 1);
    }

    /// Parlo ends a plugin that works for two seconds without a pause.
    #[test]
    fn the_longest_texts_take_no_time() {
        let started = std::time::Instant::now();
        for one in ["5 ", "1 250 ", "98765 4321 ", "1) ", "5-", "( 5 "] {
            let (message, answer) = (
                one.repeat(12_000 / one.len()),
                one.repeat(4_000 / one.len()),
            );
            missing(&message, &answer);
        }
        assert!(started.elapsed().as_secs() < 5);
    }
}
