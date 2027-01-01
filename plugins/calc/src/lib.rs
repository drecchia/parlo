//! Does the calculation in a message that begins with `=`, when the user
//! presses Enter: the send stops, and the result goes into the message box.
//!
//! [`calc`] has the calculation and calls nothing. This file has the calls.

mod calc;
mod fraction;
mod number;

use std::time::Duration;

use parlo_plugin::types::{ChatRef, CompareAndSet, Error, Hook, Label, SettingRef, Verdict, code};
use parlo_plugin::{Delivery, Level, Plugin, composer, info, log, sleep, spawn, store};

use number::Format;

/// The symbols of the setting `symbol`. No result begins with one, so a second
/// Enter sends it.
const SYMBOLS: [(&str, &str); 4] = [
    ("equals", "="),
    ("two-equals", "=="),
    ("hash", "#"),
    ("semicolon", ";"),
];

/// How long to wait for the text to be back in the message box, and how often
/// to look.
const TRIES: usize = 50;
const PAUSE: Duration = Duration::from_millis(40);

/// It goes as it was written.
const PASS: Verdict = Verdict::Continue {
    text: None,
    mentions: None,
};

struct Calculator;
parlo_plugin::export!(Calculator);

impl Plugin for Calculator {
    async fn transform(_: Delivery, hook: Hook) -> Result<Verdict, Error> {
        // Almost every message ends here, before any call.
        if !SYMBOLS
            .iter()
            .any(|(_, symbol)| hook.text.starts_with(symbol))
        {
            return Ok(PASS);
        }
        let chosen: Option<String> = store::setting(&named("symbol")).await?;
        let Some(text) = after_symbol(&hook.text, chosen.as_deref()) else {
            return Ok(PASS);
        };
        let format = Format::of(&info().await?.locale);
        let places = store::setting(&named("places")).await?.unwrap_or(2);
        let Some(done) = calc::calculate(text, format, places) else {
            return Ok(PASS);
        };
        let insert: Option<String> = store::setting(&named("insert")).await?;
        let text = done.text(insert.as_deref() == Some("both")).to_owned();
        spawn(replace(hook.chat, hook.text, text.clone()));
        // Seen where the result cannot go in: above the message box, or on the
        // card of a send that could not be given back.
        let reason = Label::with(
            "Not sent. The result is {result}",
            [("result", text.into())],
        );
        Ok(Verdict::Stop {
            reason: Some(reason),
        })
    }
}

fn named(key: &str) -> SettingRef {
    SettingRef {
        key: key.to_owned(),
        chat: None,
    }
}

/// What follows the symbol the user chose.
fn after_symbol<'a>(text: &'a str, chosen: Option<&str>) -> Option<&'a str> {
    let (_, symbol) = SYMBOLS.iter().find(|(value, _)| Some(*value) == chosen)?;
    text.strip_prefix(symbol)
}

/// `stop` gives back what was typed, and only that. So this waits for it to be
/// in the message box, and then writes over it. Whatever else is there stays.
async fn replace(chat: ChatRef, typed: String, text: String) {
    let request = CompareAndSet {
        chat,
        text,
        expect: vec![typed],
        how: None,
        cause: None,
    };
    for _ in 0..TRIES {
        if sleep(PAUSE).await.is_err() {
            return;
        }
        match composer::compare_and_set(&request).await {
            Err(error) if error.code == code::BUSY => {}
            Err(error) => return log(Level::Warn, &format!("no result: {}", error.code)),
            Ok(()) => return,
        }
    }
    log(Level::Info, "the message box was in use: no result in it");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_chosen_symbol_opens_a_calculation() {
        assert_eq!(after_symbol("=1+1", Some("equals")), Some("1+1"));
        assert_eq!(after_symbol("==1+1", Some("two-equals")), Some("1+1"));
        assert_eq!(after_symbol("=1+1", Some("hash")), None);
        assert_eq!(after_symbol("#1+1", Some("hash")), Some("1+1"));
        assert_eq!(after_symbol("1+1", Some("equals")), None);
    }
}
