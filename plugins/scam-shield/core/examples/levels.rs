//! Prints the level that each message of the corpus gets from a stranger, by its
//! set and its place alone: some of them are not to be read. It is for
//! `scripts/compare.py`, which also runs it with the rules of another commit.

#[path = "../tests/corpus/named.rs"]
mod named;
#[path = "../tests/corpus/reviewed.rs"]
mod reviewed;
#[path = "../tests/corpus/seen.rs"]
mod seen;
#[path = "../tests/corpus/tuned.rs"]
mod tuned;
#[path = "../tests/corpus/unseen.rs"]
mod unseen;

use scam_shield_core::signs::{self, Level, Sender};

#[allow(dead_code, reason = "the files name what they expect")]
#[derive(Clone, Copy)]
pub enum Expect {
    Quiet,
    Attention,
    High,
}

pub type Line = (&'static str, Expect);

fn main() {
    for (set, harmless, harmful) in [
        ("unseen", unseen::HARMLESS, unseen::HARMFUL),
        ("reviewed", reviewed::HARMLESS, reviewed::HARMFUL),
        ("named", named::HARMLESS, named::HARMFUL),
        ("seen", seen::HARMLESS, seen::HARMFUL),
        ("tuned", tuned::HARMLESS, tuned::HARMFUL),
    ] {
        for (kind, lines) in [("harmless", harmless), ("harmful", harmful)] {
            for (at, (text, _)) in lines.iter().enumerate() {
                let warning = signs::judge(&signs::read(text), Sender::default(), &[]);
                let level = match warning.map(|warning| warning.level) {
                    None => "silent",
                    Some(Level::Attention) => "attention",
                    Some(Level::High) => "high",
                };
                println!("{kind} {set} {at} {level}");
            }
        }
    }
}
