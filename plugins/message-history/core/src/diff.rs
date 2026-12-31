//! The word diff between two versions.

/// A piece of a word diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Same(String),
    Removed(String),
    Added(String),
}

/// Splits text into words and the spaces between them, keeping both, so the
/// pieces of a diff join back into the original texts.
fn tokens(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut space = None;
    for (index, ch) in text.char_indices() {
        let is_space = ch.is_whitespace();
        if space.is_some_and(|was| was != is_space) {
            out.push(&text[start..index]);
            start = index;
        }
        space = Some(is_space);
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// The longest texts the diff compares word by word. Longer ones are
/// shown as one removal and one addition: the table below grows with the
/// product of both lengths.
const DIFF_LIMIT: usize = 4_000;

/// The word diff from `old` to `new`: what stayed, what left, what came.
/// Adjacent pieces of one kind are merged.
pub fn word_diff(old: &str, new: &str) -> Vec<Piece> {
    let a = tokens(old);
    let b = tokens(new);
    let mut pieces = Vec::new();
    if a.len().saturating_mul(b.len()) > DIFF_LIMIT * DIFF_LIMIT / 16
        || a.len() > DIFF_LIMIT
        || b.len() > DIFF_LIMIT
    {
        if !old.is_empty() {
            pieces.push(Piece::Removed(old.to_owned()));
        }
        if !new.is_empty() {
            pieces.push(Piece::Added(new.to_owned()));
        }
        return pieces;
    }
    // Longest common subsequence, filled from the end.
    let mut table = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            table[i][j] = if a[i] == b[j] {
                table[i + 1][j + 1] + 1
            } else {
                table[i + 1][j].max(table[i][j + 1])
            };
        }
    }
    let push = |pieces: &mut Vec<Piece>, piece: Piece| match (pieces.last_mut(), &piece) {
        (Some(Piece::Same(last)), Piece::Same(text))
        | (Some(Piece::Removed(last)), Piece::Removed(text))
        | (Some(Piece::Added(last)), Piece::Added(text)) => last.push_str(text),
        _ => pieces.push(piece),
    };
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            push(&mut pieces, Piece::Same(a[i].to_owned()));
            i += 1;
            j += 1;
        } else if i < a.len() && (j == b.len() || table[i + 1][j] >= table[i][j + 1]) {
            // What left reads before what came in its place.
            push(&mut pieces, Piece::Removed(a[i].to_owned()));
            i += 1;
        } else {
            push(&mut pieces, Piece::Added(b[j].to_owned()));
            j += 1;
        }
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(pieces: &[Piece], keep: fn(&Piece) -> Option<&str>) -> String {
        pieces.iter().filter_map(keep).collect()
    }

    fn old_side(piece: &Piece) -> Option<&str> {
        match piece {
            Piece::Same(text) | Piece::Removed(text) => Some(text),
            Piece::Added(_) => None,
        }
    }

    fn new_side(piece: &Piece) -> Option<&str> {
        match piece {
            Piece::Same(text) | Piece::Added(text) => Some(text),
            Piece::Removed(_) => None,
        }
    }

    #[test]
    fn a_word_diff_marks_the_changed_words_and_rebuilds_both_texts() {
        let old = "see you at five today";
        let new = "see you at six today, ok";
        let pieces = word_diff(old, new);
        assert_eq!(joined(&pieces, old_side), old);
        assert_eq!(joined(&pieces, new_side), new);
        assert_eq!(pieces[0], Piece::Same("see you at ".into()));
        assert_eq!(pieces[1], Piece::Removed("five".into()));
        assert!(matches!(&pieces[2], Piece::Added(text) if text.starts_with("six")));
    }

    #[test]
    fn identical_and_empty_texts_diff_cleanly() {
        assert_eq!(word_diff("same", "same"), vec![Piece::Same("same".into())]);
        assert_eq!(word_diff("", "new"), vec![Piece::Added("new".into())]);
        assert_eq!(word_diff("old", ""), vec![Piece::Removed("old".into())]);
        assert!(word_diff("", "").is_empty());
    }

    #[test]
    fn a_huge_text_falls_back_to_one_removal_and_one_addition() {
        let old = "a ".repeat(9_000);
        let new = "b ".repeat(9_000);
        let pieces = word_diff(&old, &new);
        assert_eq!(pieces, vec![Piece::Removed(old), Piece::Added(new)]);
    }
}
