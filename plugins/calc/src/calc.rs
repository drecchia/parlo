//! The calculation: a text becomes tokens, and the tokens a result. Whatever
//! is not a whole calculation gives `None`, and the message is sent as it is.
//!
//! Amounts are fractions of whole numbers, so nothing is lost on the way:
//! `1/3*3` is 1. Only the result is rounded.

use crate::fraction::Fraction;
use crate::number::{Format, Number, is_space, stretch};

/// Limits, so that no text takes long: bytes of the text, what is inside one
/// another, and bits of a result, which are some 300 digits before the point,
/// or zeros after it. [`Fraction`] has one of its own, on the way there.
const MAX_TEXT: usize = 256;
const MAX_DEPTH: usize = 32;
const MAX_RESULT: u64 = 1000;

const CURRENCIES: [&str; 5] = ["US$", "R$", "$", "€", "£"];
/// The word in `15% of 800`.
const OF: [&str; 2] = ["of", "de"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Calculation {
    /// `1.125,00`
    result: String,
    /// `1250 × 0,9 = 1.125,00`
    both: String,
    /// A number in it could be read in two ways.
    two_ways: bool,
}

impl Calculation {
    /// What goes in the message box. There is no other place to show how a
    /// number was read, so then the calculation always goes too.
    pub fn text(&self, both: bool) -> &str {
        if both || self.two_ways {
            &self.both
        } else {
            &self.result
        }
    }
}

/// `text` is what follows the symbol.
pub fn calculate(text: &str, format: Format, places: u32) -> Option<Calculation> {
    if text.len() > MAX_TEXT {
        return None;
    }
    let tokens = read(text, format)?;
    let mut parser = Parser {
        tokens: &tokens,
        at: 0,
        depth: 0,
        operations: 0,
    };
    let value = parser.sum()?;
    // "=5" and "=10%" are no calculation.
    if parser.at < tokens.len() || parser.operations == 0 {
        return None;
    }
    if value.amount.size().unsigned_abs() > MAX_RESULT && !value.amount.is_zero() {
        return None;
    }

    // 1125, but 1.125,00 when there is money or a decimal in it.
    let whole = value.amount.whole().is_some()
        && value.currency.is_none()
        && numbers(&tokens).all(|number| number.fraction.is_empty());
    let amount = format.write(&value.amount, if whole { 0 } else { places });
    let result = match (value.currency, amount.strip_prefix('-')) {
        (None, _) => amount,
        (Some(currency), None) => format!("{currency}{amount}"),
        (Some(currency), Some(amount)) => format!("-{currency}{amount}"),
    };
    Some(Calculation {
        both: format!("{} = {result}", write(&tokens, format)),
        result,
        two_ways: numbers(&tokens).any(|number| number.two_ways),
    })
}

#[derive(Clone, Debug, PartialEq)]
enum Token<'a> {
    Number(Number),
    /// As it was written, with the space after it.
    Currency(&'a str),
    Percent,
    Open,
    Close,
    /// `+`, `-`, `*`, `/` or `^`.
    Sign(char),
    Of(&'a str),
}

fn numbers<'a>(tokens: &'a [Token<'_>]) -> impl Iterator<Item = &'a Number> {
    tokens.iter().filter_map(|token| match token {
        Token::Number(number) => Some(number),
        _ => None,
    })
}

/// A number that reads only one way decides how `1.250` is read, before or
/// after it. Without one, or with one against another, the language does.
fn read(text: &str, format: Format) -> Option<Vec<Token<'_>>> {
    let found = tokens(text, format.decimal)?;
    let proven = |sign| numbers(&found).any(|number| number.proves == Some(sign));
    match (proven('.'), proven(',')) {
        (true, false) if format.decimal != '.' => tokens(text, '.'),
        (false, true) if format.decimal != ',' => tokens(text, ','),
        _ => Some(found),
    }
}

/// `decimal` is for the numbers that can be read in two ways.
fn tokens(text: &str, decimal: char) -> Option<Vec<Token<'_>>> {
    let blank = |c: char| c == ' ' || is_space(c);
    let mut tokens = Vec::new();
    let mut rest = text.trim_start_matches(blank);
    while let Some(first) = rest.chars().next() {
        let (token, length) = match first {
            '0'..='9' | '.' | ',' => {
                let number = stretch(rest);
                (Token::Number(Number::read(number, decimal)?), number.len())
            }
            '+' | '-' | '*' | '/' | '^' => (Token::Sign(first), 1),
            '×' => (Token::Sign('*'), first.len_utf8()),
            '÷' => (Token::Sign('/'), first.len_utf8()),
            '−' => (Token::Sign('-'), first.len_utf8()),
            '%' => (Token::Percent, 1),
            '(' => (Token::Open, 1),
            ')' => (Token::Close, 1),
            _ => {
                if let Some(word) = one_of(&OF, rest) {
                    (Token::Of(word), word.len())
                } else {
                    let name = one_of(&CURRENCIES, rest)?;
                    let space = rest[name.len()..].chars().next().filter(|c| blank(*c));
                    let length = name.len() + space.map_or(0, char::len_utf8);
                    (Token::Currency(&rest[..length]), length)
                }
            }
        };
        tokens.push(token);
        rest = rest[length..].trim_start_matches(blank);
    }
    Some(tokens)
}

/// The one of `names` that `text` begins with, in any case, as it is written.
fn one_of<'a>(names: &[&str], text: &'a str) -> Option<&'a str> {
    names.iter().find_map(|name| {
        let start = text.get(..name.len())?;
        start.eq_ignore_ascii_case(name).then_some(start)
    })
}

/// The calculation as it was read: `1250 × 0,9`.
fn write(tokens: &[Token], format: Format) -> String {
    let mut text = String::new();
    // Whether an operand comes next, so that a `-` belongs to it.
    let mut starts = true;
    for token in tokens {
        match token {
            Token::Number(number) => text.push_str(&number.write(format)),
            Token::Currency(name) => text.push_str(name),
            Token::Percent => text.push('%'),
            Token::Open => text.push('('),
            Token::Close => text.push(')'),
            Token::Of(word) => text.extend([" ", word, " "]),
            Token::Sign('^') => text.push('^'),
            Token::Sign(sign) if starts => text.push(*sign),
            Token::Sign('*') => text.push_str(" × "),
            Token::Sign('/') => text.push_str(" ÷ "),
            Token::Sign(sign) => text.extend([' ', *sign, ' ']),
        }
        starts = matches!(
            token,
            Token::Sign(_) | Token::Of(_) | Token::Open | Token::Currency(_)
        );
    }
    text
}

/// An amount, and what it counts.
struct Value<'a> {
    amount: Fraction,
    currency: Option<&'a str>,
    /// `10%` by itself: taken from 1250, it is 10% of 1250.
    percent: bool,
}

/// Reads and calculates in one go. The methods go from what binds the least to
/// what binds the most.
struct Parser<'a> {
    tokens: &'a [Token<'a>],
    at: usize,
    depth: usize,
    operations: usize,
}

impl<'a> Parser<'a> {
    fn take(&mut self, wanted: &Token) -> bool {
        let found = self.tokens.get(self.at) == Some(wanted);
        self.at += usize::from(found);
        found
    }

    /// `product + product - product`
    fn sum(&mut self) -> Option<Value<'a>> {
        let mut left = self.product()?;
        loop {
            let minus = self.take(&Token::Sign('-'));
            if !minus && !self.take(&Token::Sign('+')) {
                return Some(left);
            }
            self.operations += 1;
            let mut right = self.product()?;
            let percent = left.percent && right.percent;
            if minus {
                right.amount = right.amount.negative();
            }
            let amount = if right.percent && !left.percent {
                // 1250-10% is 1250 times 1-10%.
                let one = Fraction::new(1.into(), 1.into());
                left.amount.times(&one.plus(&right.amount)?)?
            } else {
                left.amount.plus(&right.amount)?
            };
            left = Value {
                amount,
                currency: common(left.currency, right.currency)?,
                percent,
            };
        }
    }

    /// `signed * signed / signed`, and `15% of signed`
    fn product(&mut self) -> Option<Value<'a>> {
        let mut left = self.signed()?;
        loop {
            let sign = self.tokens.get(self.at);
            left = match sign {
                Some(Token::Sign('*' | '/')) | Some(Token::Of(_)) => {
                    self.at += 1;
                    self.operations += 1;
                    let right = self.signed()?;
                    match sign {
                        Some(Token::Sign('/')) => divide(left, right)?,
                        Some(Token::Of(_)) if !left.percent => return None,
                        of => Value {
                            amount: left.amount.times(&right.amount)?,
                            // R$ 2 times R$ 3 is no money.
                            currency: match (left.currency, right.currency) {
                                (Some(_), Some(_)) => return None,
                                (left, right) => left.or(right),
                            },
                            percent: right.percent && matches!(of, Some(Token::Of(_))),
                        },
                    }
                }
                _ => return Some(left),
            };
        }
    }

    /// `-power`. Every way to go deeper comes through here.
    fn signed(&mut self) -> Option<Value<'a>> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let value = if self.take(&Token::Sign('-')) {
            let mut value = self.signed()?;
            value.amount = value.amount.negative();
            value
        } else {
            self.power()?
        };
        self.depth -= 1;
        Some(value)
    }

    /// `percent ^ signed`, so `-2^2` is -4 and `2^3^2` is 512
    fn power(&mut self) -> Option<Value<'a>> {
        let base = self.percent()?;
        if !self.take(&Token::Sign('^')) {
            return Some(base);
        }
        self.operations += 1;
        let exponent = self.signed()?;
        if base.currency.is_some() || exponent.currency.is_some() {
            return None;
        }
        Some(Value {
            amount: base.amount.power(&exponent.amount)?,
            currency: None,
            percent: false,
        })
    }

    /// `operand%`
    fn percent(&mut self) -> Option<Value<'a>> {
        let mut value = self.operand()?;
        if self.take(&Token::Percent) {
            if value.currency.is_some() {
                return None;
            }
            let hundred = Fraction::new(100.into(), 1.into());
            value.amount = value.amount.over(&hundred)?;
            value.percent = true;
        }
        Some(value)
    }

    /// `(sum)`, `1250`, `R$ 1250` or `R$ -1250`
    fn operand(&mut self) -> Option<Value<'a>> {
        if self.take(&Token::Open) {
            let value = self.sum()?;
            return self.take(&Token::Close).then_some(value);
        }
        let currency = match self.tokens.get(self.at)? {
            Token::Currency(name) => Some(*name),
            _ => None,
        };
        self.at += usize::from(currency.is_some());
        let minus = currency.is_some() && self.take(&Token::Sign('-'));
        let Token::Number(number) = self.tokens.get(self.at)? else {
            return None;
        };
        self.at += 1;
        let amount = number.amount()?;
        Some(Value {
            amount: if minus { amount.negative() } else { amount },
            currency,
            percent: false,
        })
    }
}

fn divide<'a>(left: Value<'a>, right: Value<'a>) -> Option<Value<'a>> {
    let currency = match (left.currency, right.currency) {
        (currency, None) => currency,
        // How many times R$ 2 fit in R$ 10.
        (Some(_), Some(_)) => common(left.currency, right.currency).map(|_| None)?,
        (None, Some(_)) => return None,
    };
    Some(Value {
        amount: left.amount.over(&right.amount)?,
        currency,
        percent: false,
    })
}

/// The currency of a sum. `R$ 100 + 50` is money, and `R$ 1 + US$ 1` nothing.
fn common<'a>(left: Option<&'a str>, right: Option<&'a str>) -> Option<Option<&'a str>> {
    let name = |written: &str| written.trim_end().to_ascii_uppercase();
    match (left, right) {
        (Some(left), Some(right)) if name(left) != name(right) => None,
        _ => Some(left.or(right)),
    }
}

#[cfg(test)]
mod tests;
