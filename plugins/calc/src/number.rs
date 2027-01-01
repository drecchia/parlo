//! How a number is read, and how it is written.

use num_bigint::BigInt;
use num_traits::{Signed, Zero};

use crate::fraction::Fraction;

/// Digits of one number, at most.
const MAX_DIGITS: usize = 40;

const NO_BREAK: char = '\u{a0}';
const NARROW: char = '\u{202f}';

/// The signs of a language: `1.250,50` or `1,250.50`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub decimal: char,
    group: char,
}

impl Format {
    /// `locale` is the language of Parlo's window, such as `pt-BR`. The host
    /// says `en` for those after `it` and after `uk`, for now.
    pub fn of(locale: &str) -> Self {
        let (decimal, group) = match locale.split('-').next() {
            Some("pt" | "de" | "es" | "it" | "tr" | "id" | "jv" | "su" | "nl") => (',', '.'),
            Some("fr" | "ru" | "uk" | "pl" | "cs") => (',', NO_BREAK),
            _ => ('.', ','),
        };
        Self { decimal, group }
    }

    /// Rounded to `places`, halves away from zero, as in `-1.250,50`. What
    /// would look like zero, and is not, has two digits that say something:
    /// `0,0033`.
    pub fn write(self, amount: &Fraction, mut places: u32) -> String {
        let mut scaled = amount.rounded(places);
        if scaled.is_zero() && !amount.is_zero() {
            places = amount.zeros() + 2;
            scaled = amount.rounded(places);
            if (&scaled % BigInt::from(10)).is_zero() {
                places -= 1;
                scaled /= 10;
            }
        }
        let places = places as usize;
        // At least one digit before the decimals.
        let digits = format!("{:0>1$}", scaled.abs().to_string(), places + 1);
        let (whole, fraction) = digits.split_at(digits.len() - places);
        let mut text = String::new();
        if scaled.is_negative() {
            text.push('-');
        }
        for (at, digit) in whole.char_indices() {
            if at > 0 && (whole.len() - at).is_multiple_of(3) {
                text.push(self.group);
            }
            text.push(digit);
        }
        if places > 0 {
            text.push(self.decimal);
            text.push_str(fraction);
        }
        text
    }
}

/// A number as it was read: its digits, without the signs between thousands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Number {
    pub whole: String,
    pub fraction: String,
    /// As `1.250` can, whoever decided.
    pub two_ways: bool,
    /// The sign of decimals, where the number leaves no doubt about it: in
    /// `1.250,00`, and in `1.250.000` too.
    pub proves: Option<char>,
}

impl Number {
    /// Reads `1250`, `0,9`, `.5`, `1.250,00` and `1,250.00`, in any language.
    /// Only one sign with three digits after it can be read in two ways, and
    /// then `decimal` decides.
    pub fn read(text: &str, decimal: char) -> Option<Self> {
        let sign = |c: char| !c.is_ascii_digit();
        let number = |whole: String, fraction: &str, two_ways, proves| Self {
            whole,
            fraction: fraction.to_owned(),
            two_ways,
            proves,
        };
        let found = if let Some(at) = text.rfind(sign) {
            let last = text[at..].chars().next()?;
            let (before, after) = (&text[..at], &text[at + last.len_utf8()..]);
            // "5," is not finished.
            if after.is_empty() {
                return None;
            }
            let other = before.chars().find(|c| sign(*c));
            match (other, join_groups(text, last)) {
                // 1 250, with the space that is no point nor comma
                (_, grouped) if is_space(last) => number(grouped?, "", false, None),
                // 1.250.000
                (Some(other), grouped) if other == last => {
                    let decimal = if last == '.' { ',' } else { '.' };
                    number(grouped?, "", false, Some(decimal))
                }
                // 1.250,00
                (Some(other), _) => number(join_groups(before, other)?, after, false, Some(last)),
                // 1.250, where the sign is not the one of decimals
                (None, Some(whole)) if last != decimal => number(whole, "", true, None),
                (None, Some(_)) => number(before.to_owned(), after, true, None),
                // 0,9
                (None, None) => number(before.to_owned(), after, false, Some(last)),
            }
        } else {
            number(text.to_owned(), "", false, None)
        };
        // 01 is of a date or a code, and no amount.
        let padded = found.whole.len() > 1 && found.whole.starts_with('0');
        let digits = found.whole.len() + found.fraction.len();
        (!padded && digits <= MAX_DIGITS).then_some(found)
    }

    pub fn amount(&self) -> Option<Fraction> {
        let digits = format!("{}{}", self.whole, self.fraction);
        let unit = BigInt::from(10).pow(u32::try_from(self.fraction.len()).ok()?);
        Some(Fraction::new(digits.parse().ok()?, unit))
    }

    /// Without signs between thousands, so that it shows how it was read.
    pub fn write(&self, format: Format) -> String {
        let whole = if self.whole.is_empty() {
            "0"
        } else {
            &self.whole
        };
        if self.fraction.is_empty() {
            whole.to_owned()
        } else {
            format!("{whole}{}{}", format.decimal, self.fraction)
        }
    }
}

/// The digits of `1.250.000`. None when the groups are not of three.
fn join_groups(text: &str, sign: char) -> Option<String> {
    let mut groups = text.split(sign);
    let first = groups.next()?;
    let starts = (1..=3).contains(&first.len()) && !first.starts_with('0');
    let digits = |group: &str| group.bytes().all(|byte| byte.is_ascii_digit());
    let whole = starts && digits(first) && groups.all(|group| group.len() == 3 && digits(group));
    whole.then(|| text.replace(sign, ""))
}

/// The spaces some languages write between thousands, and this plugin too.
pub fn is_space(c: char) -> bool {
    c == NO_BREAK || c == NARROW
}

/// The stretch at the start of `text` that may be a number.
pub fn stretch(text: &str) -> &str {
    let digit = |text: &str| text.starts_with(|c: char| c.is_ascii_digit());
    let end = text.char_indices().find(|&(at, c)| {
        let inside = is_space(c) && digit(&text[at + c.len_utf8()..]);
        !(c.is_ascii_digit() || c == '.' || c == ',' || inside)
    });
    end.map_or(text, |(at, _)| &text[..at])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str, locale: &str) -> Option<(String, bool)> {
        let format = Format::of(locale);
        let number = Number::read(text, format.decimal)?;
        Some((number.write(format), number.two_ways))
    }

    #[test]
    fn what_reads_one_way_reads_so_in_every_language() {
        for (text, pt, en) in [
            ("1250", "1250", "1250"),
            ("0,9", "0,9", "0.9"),
            ("0.9", "0,9", "0.9"),
            (",5", "0,5", "0.5"),
            ("0.125", "0,125", "0.125"),
            ("1250.125", "1250,125", "1250.125"),
            ("1.250,00", "1250,00", "1250.00"),
            ("1,250.00", "1250,00", "1250.00"),
            ("1.250.000", "1250000", "1250000"),
            ("1,250,000.5", "1250000,5", "1250000.5"),
            ("1\u{a0}250\u{a0}000,5", "1250000,5", "1250000.5"),
            ("1\u{202f}250", "1250", "1250"),
        ] {
            assert_eq!(read(text, "pt-BR"), Some((pt.to_owned(), false)), "{text}");
            assert_eq!(read(text, "en"), Some((en.to_owned(), false)), "{text}");
        }
    }

    #[test]
    fn what_reads_two_ways_follows_the_language_and_says_so() {
        assert_eq!(read("1.250", "pt-BR"), Some(("1250".to_owned(), true)));
        assert_eq!(read("1.250", "en"), Some(("1.250".to_owned(), true)));
        assert_eq!(read("1,250", "pt-BR"), Some(("1,250".to_owned(), true)));
        assert_eq!(read("1,250", "en"), Some(("1250".to_owned(), true)));
    }

    #[test]
    fn what_is_no_number_is_refused() {
        for text in [
            "",
            ".",
            ",",
            "5,",
            "5.",
            "1.25.000",
            "0.125.000",
            "1,2,3",
            "1.250,000,000",
            "1.2.3,4",
            "1..250",
            "1.250 000",
            "1234.567,8",
        ] {
            let text = text.replace(' ', "\u{a0}");
            if !text.is_empty() {
                assert_eq!(read(&text, "pt-BR"), None, "{text}");
                assert_eq!(read(&text, "en"), None, "{text}");
            }
        }
        assert_eq!(read(&"9".repeat(41), "en"), None);
        assert!(read(&"9".repeat(40), "en").is_some());
    }

    #[test]
    fn a_result_is_rounded_and_written_as_the_language_does() {
        let write = |numerator: i64, denominator: i64, places, locale| {
            let amount = Fraction::new(numerator.into(), denominator.into());
            Format::of(locale).write(&amount, places)
        };
        assert_eq!(write(1125, 1, 2, "pt-BR"), "1.125,00");
        assert_eq!(write(1125, 1, 2, "en"), "1,125.00");
        assert_eq!(write(1_234_567, 1, 0, "fr"), "1\u{a0}234\u{a0}567");
        assert_eq!(write(-123_456, 1, 0, "en"), "-123,456");
        assert_eq!(write(1, 200, 2, "en"), "0.01");
        assert_eq!(write(-1, 200, 2, "en"), "-0.01");
        assert_eq!(write(-1, 300, 2, "en"), "-0.0033");
        assert_eq!(write(0, 1, 0, "en"), "0");
    }
}
