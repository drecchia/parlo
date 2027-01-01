//! Lays a model's answer over the text, and takes from it only how words are
//! spelled.

use std::iter;

use serde::{Deserialize, Serialize};

use crate::mask::{self, Masked};
use crate::words::{self, Dictionary, is_letter};

/// A text in the order it is written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Piece {
    Same(String),
    Changed {
        from: String,
        to: String,
        /// It can leave without being shown: see [`words::is_plain`].
        plain: bool,
    },
}

/// Words an answer may be ahead or behind by, for those it split and joined.
const DRIFT: usize = 32;

/// A text with its mistakes fixed, and every change on its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fix {
    pub pieces: Vec<Piece>,
}

/// The answer did something else than fix typing mistakes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reworded;

impl Fix {
    /// What is written.
    pub fn original(&self) -> String {
        self.join(|_, from, _| from)
    }

    /// What would leave.
    pub fn text(&self) -> String {
        self.join(|_, _, to| to)
    }

    fn join<'a>(&'a self, pick: impl Fn(usize, &'a str, &'a str) -> &'a str) -> String {
        let pieces = self.pieces.iter().enumerate();
        pieces
            .map(|(at, piece)| match piece {
                Piece::Same(text) => text,
                Piece::Changed { from, to, .. } => pick(at, from, to),
            })
            .collect()
    }

    /// What was written and what it became, with the place in `pieces`.
    pub fn changes(&self) -> impl Iterator<Item = (usize, &str, &str)> {
        let pieces = self.pieces.iter().enumerate();
        pieces.filter_map(|(at, piece)| match piece {
            Piece::Same(_) => None,
            Piece::Changed { from, to, .. } => Some((at, from.as_str(), to.as_str())),
        })
    }

    /// Whether it can leave without being shown, where the user chose that.
    pub fn is_plain(&self) -> bool {
        let shown = |piece: &Piece| matches!(piece, Piece::Changed { plain: false, .. });
        !self.pieces.iter().any(shown)
    }

    /// The word the change at `at` is of, which can go to the dictionary.
    pub fn word(&self, at: usize) -> Option<&str> {
        match self.pieces.get(at)? {
            Piece::Changed { from, .. } if from.chars().all(|c| !c.is_whitespace()) => {
                from.contains(is_letter).then_some(from)
            }
            _ => None,
        }
    }

    /// Leaves `word` as it was, wherever it is.
    pub fn leave(&mut self, word: &str) {
        let word = word.to_lowercase();
        for piece in &mut self.pieces {
            if let Piece::Changed { from, .. } = piece
                && from.to_lowercase() == word
            {
                *piece = Piece::Same(std::mem::take(from));
            }
        }
    }

    fn push(&mut self, text: &str) {
        match self.pieces.last_mut() {
            Some(Piece::Same(before)) => before.push_str(text),
            _ if text.is_empty() => {}
            _ => self.pieces.push(Piece::Same(text.to_owned())),
        }
    }
}

/// Words with what stands between them: one gap more than words.
#[derive(Debug, Default)]
struct Part<'a> {
    gaps: Vec<&'a str>,
    words: Vec<&'a str>,
}

/// A text as parts with one fixed thing between two of them: a mark, a line
/// break, an emoji, a sign of markup.
#[derive(Debug)]
struct Parsed<'a> {
    parts: Vec<Part<'a>>,
    fixed: Vec<&'a str>,
}

enum Token {
    Word,
    Gap,
    Fixed,
}

/// The first token of `text`, which is not empty, and its bytes.
fn token(text: &str) -> (Token, usize) {
    let next = text.chars().next().unwrap_or_default();
    if is_letter(next) {
        // An apostrophe or a hyphen belongs to the word it is inside of.
        let end = text.char_indices().find(|(at, c)| {
            let after = &text[at + c.len_utf8()..];
            !is_letter(*c) && !("'’-".contains(*c) && after.starts_with(is_letter))
        });
        return (Token::Word, end.map_or(text.len(), |(at, _)| at));
    }
    if next != '\n' && next.is_whitespace() || ".,;:!?…¿¡'’‘-–—".contains(next) {
        return (Token::Gap, next.len_utf8());
    }
    (Token::Fixed, mask::mark(text).max(next.len_utf8()))
}

impl<'a> Parsed<'a> {
    fn new(text: &'a str) -> Self {
        let mut parsed = Self {
            parts: Vec::new(),
            fixed: Vec::new(),
        };
        let mut part = Part::default();
        let (mut at, mut gap) = (0, 0);
        while at < text.len() {
            let (kind, length) = token(&text[at..]);
            let found = &text[at..at + length];
            if !matches!(kind, Token::Gap) {
                part.gaps.push(&text[gap..at]);
                gap = at + length;
            }
            match kind {
                Token::Word => part.words.push(found),
                Token::Gap => {}
                Token::Fixed => {
                    parsed.parts.push(std::mem::take(&mut part));
                    parsed.fixed.push(found);
                }
            }
            at += length;
        }
        part.gaps.push(&text[gap..]);
        parsed.parts.push(part);
        parsed
    }

    /// Whether each word stays as it is, part by part.
    fn kept(&self, dictionary: &Dictionary) -> Vec<Vec<bool>> {
        let mut words = self.parts.iter().flat_map(|part| &part.words);
        let shouting = !words.any(|word| word.contains(char::is_lowercase));
        let ends = |gap: &str| gap.contains(['.', '!', '?', '…', ':']);
        let mut first = true;
        let fixed = self.fixed.iter().copied().chain(iter::once(""));
        let parts = self.parts.iter().zip(fixed);
        parts
            .map(|(part, fixed)| {
                let kept = part.words.iter().zip(&part.gaps).map(|(word, gap)| {
                    let begins = std::mem::take(&mut first) || ends(gap);
                    dictionary.keeps(word, begins, shouting)
                });
                let kept = kept.collect();
                first |= ends(part.gaps[part.words.len()]) || fixed == "\n";
                kept
            })
            .collect()
    }
}

/// The words of a text that stay as they are, each once, and whether there is
/// any other to look at.
pub fn survey<'a>(masked: &'a Masked, dictionary: &Dictionary) -> (Vec<&'a str>, bool) {
    let parsed = Parsed::new(&masked.text);
    let mut kept: Vec<&str> = Vec::new();
    let mut any = false;
    for (part, stays) in parsed.parts.iter().zip(parsed.kept(dictionary)) {
        for (word, stays) in part.words.iter().copied().zip(stays) {
            if !stays {
                any = true;
            } else if !kept.contains(&word) {
                kept.push(word);
            }
        }
    }
    (kept, any)
}

/// What `answer` fixed in the text. An error when it is not the same words in
/// the same order between the same fixed things.
pub fn read(masked: &Masked, answer: &str, dictionary: &Dictionary) -> Result<Fix, Reworded> {
    let text = masked.text.as_str();
    // Some write the other apostrophe, whichever the user types.
    let (theirs, users) = if text.contains('’') {
        ('\'', "’")
    } else {
        ('’', "'")
    };
    let answer = answer.trim().replace(theirs, users);
    if answer.len() > text.len() * 2 + 64 {
        return Err(Reworded);
    }
    let (ours, theirs) = (Parsed::new(text), Parsed::new(&answer));
    if ours.fixed != theirs.fixed {
        return Err(Reworded);
    }
    let kept = ours.kept(dictionary);
    let mut fix = Fix { pieces: Vec::new() };
    for (number, (part, answered)) in ours.parts.iter().zip(&theirs.parts).enumerate() {
        lay(part, answered, &kept[number], &mut fix)?;
        if let Some(fixed) = ours.fixed.get(number) {
            fix.push(masked.behind(fixed).unwrap_or(fixed));
        }
    }
    Ok(fix)
}

/// Adds the words of `ours`, spelled as in `theirs`. What stands before the
/// first and after the last is the user's: a full stop more is another tone.
fn lay(ours: &Part, theirs: &Part, kept: &[bool], fix: &mut Fix) -> Result<(), Reworded> {
    let steps = align(ours, theirs, kept).ok_or(Reworded)?;
    fix.push(ours.gaps[0]);
    let (mut i, mut j) = (0, 0);
    for (x, y) in steps {
        let from = match x {
            1 => ours.words[i].to_owned(),
            _ => [ours.words[i], ours.gaps[i + 1], ours.words[i + 1]].concat(),
        };
        let to = words::in_capitals_of(&from, &theirs.words[j..j + y].join(" "));
        if kept[i] || words::looks_alike(&from, &to) {
            fix.push(&from);
        } else {
            let plain = words::is_plain(&from, &to);
            fix.pieces.push(Piece::Changed { from, to, plain });
        }
        (i, j) = (i + x, j + y);
        let (from, to) = (ours.gaps[i], theirs.gaps[j]);
        if i < ours.words.len() && is_respaced(from, to) {
            fix.pieces.push(Piece::Changed {
                from: from.to_owned(),
                to: to.to_owned(),
                plain: false,
            });
        } else {
            fix.push(from);
        }
    }
    Ok(())
}

/// Whether only the spaces around the same punctuation changed, as in
/// "bem ,sim". Any other punctuation is how the user writes.
fn is_respaced(from: &str, to: &str) -> bool {
    let marks = |gap: &str| -> String { gap.chars().filter(|c| !c.is_whitespace()).collect() };
    let spaced = |gap: &str| gap.split_whitespace().collect::<Vec<_>>() != [marks(gap)];
    let spaces = |gap: &str| {
        (
            gap.starts_with(char::is_whitespace),
            spaced(gap),
            gap.ends_with(char::is_whitespace),
        )
    };
    !marks(from).is_empty() && marks(from) == marks(to) && spaces(from) != spaces(to)
}

/// How the words of both pair up, as how many of ours became how many of
/// theirs: one to one, or a word split or two joined. The pairing with the
/// fewest changes; none when a word is another one, missing or new.
fn align(ours: &Part, theirs: &Part, kept: &[bool]) -> Option<Vec<(usize, usize)>> {
    let (n, m) = (ours.words.len(), theirs.words.len());
    if n > m * 2 || m > n * 2 {
        return None;
    }
    let cell = |i: usize, j: usize| i * (m + 1) + j;
    let mut best: Vec<Option<(usize, (usize, usize))>> = vec![None; (n + 1) * (m + 1)];
    best[0] = Some((0, (0, 0)));
    for i in 0..n {
        for j in 0..m {
            let Some((so_far, _)) = best[cell(i, j)].filter(|_| i.abs_diff(j) <= DRIFT) else {
                continue;
            };
            for (x, y) in [(1, 1), (1, 2), (2, 1)] {
                if i + x > n || j + y > m {
                    continue;
                }
                let only_space = |gap: &str| !gap.is_empty() && gap.trim().is_empty();
                if x == 2 && (kept[i] || kept[i + 1] || !only_space(ours.gaps[i + 1]))
                    || y == 2 && !only_space(theirs.gaps[j + 1])
                {
                    continue;
                }
                let (from, to) = (&ours.words[i..i + x], &theirs.words[j..j + y]);
                let cost = if from == to {
                    Some(0)
                } else if kept[i] {
                    // Whatever it became is put back.
                    let (a, b) = (words::fold(from[0]), words::fold(&to.concat()));
                    Some(1 + words::distance(&a, &b).unwrap_or(a.len() + b.len()))
                } else {
                    words::respelled(from, to).map(|apart| apart + 1)
                };
                let Some(cost) = cost.map(|cost| cost + so_far) else {
                    continue;
                };
                let there = &mut best[cell(i + x, j + y)];
                if there.is_none_or(|(known, _)| cost < known) {
                    *there = Some((cost, (x, y)));
                }
            }
        }
    }
    let mut steps = Vec::with_capacity(n);
    let (mut i, mut j) = (n, m);
    while (i, j) != (0, 0) {
        let (_, (x, y)) = best[cell(i, j)]?;
        steps.push((x, y));
        (i, j) = (i - x, j - y);
    }
    steps.reverse();
    Some(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed_with(own: &str, text: &str, answer: &str) -> Result<Fix, Reworded> {
        let masked = Masked::new(text);
        let fix = read(&masked, answer, &Dictionary::new(own))?;
        assert_eq!(fix.original(), text);
        Ok(fix)
    }

    /// The text that would leave.
    fn fixed(text: &str, answer: &str) -> Result<String, Reworded> {
        fixed_with("", text, answer).map(|fix| fix.text())
    }

    #[test]
    fn spelling_accents_and_split_words_are_fixed() {
        for (text, answer) in [
            ("voce nao vem oje?", "você não vem hoje?"),
            ("derrepente ele saiu", "de repente ele saiu"),
            ("ta em baixo da mesa", "ta embaixo da mesa"),
            ("i recieve teh mail", "i receive the mail"),
            ("dont do that", "don't do that"),
            ("bem ,sim", "bem, sim"),
            ("oi,tudo certo", "oi, tudo certo"),
            ("as casa bonita", "as casas bonitas"),
        ] {
            assert_eq!(fixed(text, answer).as_deref(), Ok(answer), "{text}");
        }
    }

    #[test]
    fn a_rewrite_is_thrown_away() {
        for (text, answer) in [
            ("isso ta chato", "isso está desagradável"),
            ("vou casa", "vou para casa"),
            ("vou pra casa agora", "vou pra casa"),
            ("vem ca agora", "agora vem cá"),
            ("me manda o arquivo", "Claro! me manda o arquivo"),
            ("good morning", "bom dia"),
            ("me liga", ""),
            ("me liga", "me liga\n\n(nenhum erro)"),
            ("me liga", "⟦1⟧ me liga"),
            ("me liga", "me liga 2"),
            ("me liga", "\"me liga\""),
        ] {
            assert_eq!(fixed(text, answer), Err(Reworded), "{answer}");
        }
    }

    #[test]
    fn hidden_things_emoji_and_markup_stay_where_they_are() {
        let text = "voce viu *https://x.com/a* e _isso_ 👍🏽\nliga pra 99999-1234";
        let right = "você viu *⟦1⟧ e _isso_ 👍🏽\nliga pra ⟦2⟧";
        assert_eq!(
            fixed(text, right).as_deref(),
            Ok("você viu *https://x.com/a* e _isso_ 👍🏽\nliga pra 99999-1234")
        );
        for answer in [
            // Swapped, dropped, said twice, made up.
            "você viu *⟦2⟧ e _isso_ 👍🏽\nliga pra ⟦1⟧",
            "você viu * e _isso_ 👍🏽\nliga pra ⟦2⟧",
            "você viu *⟦1⟧ e _isso_ 👍🏽\nliga pra ⟦2⟧⟦2⟧",
            "você viu *https://evil.com e _isso_ 👍🏽\nliga pra ⟦2⟧",
            // Another emoji, markup gone or moved, lines joined.
            "você viu *⟦1⟧ e _isso_ 👍\nliga pra ⟦2⟧",
            "você viu ⟦1⟧ e _isso_ 👍🏽\nliga pra ⟦2⟧",
            "você viu *⟦1⟧ _e isso_ 👍🏽\nliga pra ⟦2⟧",
            "você viu *⟦1⟧ e _isso_ 👍🏽 liga pra ⟦2⟧",
        ] {
            assert_eq!(fixed(text, answer), Err(Reworded), "{answer}");
        }
    }

    #[test]
    fn slang_names_and_the_dictionary_are_put_back() {
        for (own, text, answer, left) in [
            ("", "vc ta atrazado", "você está atrasado", "vc ta atrasado"),
            ("", "blz pq nao", "beleza por que não", "blz pq não"),
            ("", "kkkk nao", "kkk não", "kkkk não"),
            (
                "",
                "o Thiago nao vem",
                "o Tiago não vem",
                "o Thiago não vem",
            ),
            (
                "",
                "manda pro INSS oje",
                "manda pro INPS hoje",
                "manda pro INSS hoje",
            ),
            ("zeh", "o zeh nao vem", "o zé não vem", "o zeh não vem"),
        ] {
            let fix = fixed_with(own, text, answer).unwrap();
            assert_eq!(fix.text(), left, "{text}");
        }
    }

    #[test]
    fn tone_capitals_and_punctuation_stay_the_users() {
        for (text, answer) in [
            ("tudo bem", "Tudo bem."),
            ("vai", "Vai?"),
            ("oi ana tudo bem", "Oi, Ana, tudo bem?"),
            ("espera... ja vi", "espera… ja vi"),
            ("para!! agora", "para! agora"),
            ("ok  ok", "ok ok"),
            ("sim - claro", "sim \u{2014} claro"),
        ] {
            assert_eq!(fixed(text, answer).as_deref(), Ok(text));
        }
        assert_eq!(fixed("nao sei", "Não sei.").as_deref(), Ok("não sei"));
        assert_eq!(fixed("dont", "don’t").as_deref(), Ok("don't"));
        assert_eq!(fixed("it’s teh", "it's the").as_deref(), Ok("it’s the"));
    }

    #[test]
    fn a_change_nobody_can_see_is_none() {
        for (text, answer) in [("cafe\u{301}", "café"), ("café", "cafe\u{301}")] {
            let fix = fixed_with("", text, answer).unwrap();
            assert_eq!(fix.changes().count(), 0);
            assert_eq!(fix.text(), text);
        }
    }

    #[test]
    fn a_change_can_be_taken_back() {
        let text = "recieve it, Recieve bem ,sim";
        let mut fix = fixed_with("", text, "receive it, Receive bem, sim").unwrap();
        let changes: Vec<_> = fix.changes().map(|(_, from, to)| (from, to)).collect();
        // The second has a capital where no sentence begins.
        assert_eq!(changes, [("recieve", "receive"), (" ,", ", ")]);
        let places: Vec<_> = fix.changes().map(|(at, ..)| at).collect();
        assert_eq!(fix.word(places[0]), Some("recieve"));
        assert_eq!(fix.word(places[1]), None);
        fix.leave("RECIEVE");
        assert_eq!(fix.text(), "recieve it, Recieve bem, sim");
        assert_eq!(fix.word(places[0]), None);
    }

    #[test]
    fn a_text_with_nothing_to_fix_is_told_before_asking() {
        let survey = |text: &str| {
            let masked = Masked::new(text);
            let (kept, any) = super::survey(&masked, &Dictionary::new("zeh"));
            (kept.join(" "), any)
        };
        for text in ["👍", "", "https://x.com 42", "kkkk blz", "zeh!"] {
            assert!(!survey(text).1, "{text}");
        }
        assert_eq!(survey("vc viu o zeh? vc viu"), ("vc zeh".to_owned(), true));
    }

    #[test]
    fn a_long_hostile_answer_is_read_in_time() {
        // Slang pairs up with anything, so every pairing is tried.
        let text = ["vc"; 660].join(" ");
        let started = std::time::Instant::now();
        assert_eq!(
            fixed(&text, &["ab"; 660].join(" ")).as_deref(),
            Ok(&text[..])
        );
        assert!(fixed(&text, &["ab"; 720].join(" ")).is_err());
        assert!(started.elapsed().as_secs() < 5);
    }
}
