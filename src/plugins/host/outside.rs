//! What the engine tells the rest of the host.

use std::sync::Weak;

use super::super::engine::{self, Line, Toast};
use super::super::types::ReadyReason;
use super::{News, Shared};

pub(super) struct Outside(pub Weak<Shared>);

impl engine::Outside for Outside {
    fn toast(&self, plugin: &str, toast: Toast) {
        let Some(shared) = self.0.upgrade() else {
            return;
        };
        let plugin = plugin.to_owned();
        shared.tell(News::Toast { plugin, toast });
    }

    fn log(&self, plugin: &str, line: &Line) {
        let Some(shared) = self.0.upgrade() else {
            return;
        };
        // An idle stop is not one of these, and keeps the session's trees.
        if matches!(line, Line::Ended { .. }) {
            shared.tell(News::Trapped {
                plugin: plugin.to_owned(),
            });
        }
        // Nobody reads what it writes until the user resumes it, and then it
        // must not find what was said meanwhile.
        if matches!(line, Line::Suspended(_) | Line::ReadyGivenUp) {
            shared.audio.silence(plugin);
        }
        shared.log(plugin, "parlo", &line.to_string());
        if matches!(line, Line::ReadyGivenUp) {
            shared.names_settled(plugin);
            // The engine is in the middle of saying this.
            shared.files().run(|files| files.settings_are_back());
        }
    }

    fn ready_owed(&self, plugin: &str, reason: Option<ReadyReason>) {
        if let Some(shared) = self.0.upgrade() {
            shared.set_unready(plugin, reason.is_some());
            if reason.is_none() {
                shared.names_settled(plugin);
            }
            if reason.is_none() {
                shared.call_again(plugin);
            }
            let plugin = plugin.to_owned();
            shared
                .files
                .run(move |files| files.ready_owed(&plugin, reason));
        }
    }

    fn wake(&self) {
        if let Some(shared) = self.0.upgrade() {
            shared.waker.wake();
        }
    }
}

impl Shared {
    /// Adds a line to the plugin's own log.
    pub(super) fn log(&self, plugin: &str, level: &str, text: &str) {
        let path = self.logs.join(format!("{plugin}.log"));
        let line = format!(
            "{} {level}: {}\n",
            jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ"),
            redacted(text)
        );
        self.files.run(move |_| {
            if let Err(error) = append(&path, &line) {
                log::warn!("cannot write a plugin's log: {error}");
            }
        });
    }
}

/// A log is started over past this size; the one before is kept beside it.
const MAX_LOG: u64 = 1024 * 1024;

fn append(path: &std::path::Path, line: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    if std::fs::metadata(path).is_ok_and(|file| file.len() > MAX_LOG) {
        std::fs::rename(path, path.with_extension("old.log"))?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}

/// `text` on one line, without phone numbers and WhatsApp ids: whoever wrote
/// it may have been careless.
fn redacted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (index, word) in text.split_whitespace().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        if word.contains("@s.whatsapp.net")
            || word.contains("@g.us")
            || word.contains("@lid")
            || word.contains("@newsletter")
        {
            out.push_str("<id>");
            continue;
        }
        let mut digits = String::new();
        for character in word.chars().chain([' ']) {
            if character.is_numeric() {
                digits.push(character);
                continue;
            }
            if digits.chars().count() >= 7 {
                out.push_str("<number>");
            } else {
                out.push_str(&digits);
            }
            digits.clear();
            if character != ' ' {
                out.push(character);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::redacted;

    #[test]
    fn a_log_holds_no_number_and_no_line_of_its_own() {
        assert_eq!(
            redacted("retry 3 for +5511987654321\nof 5511987654321@s.whatsapp.net, 404"),
            "retry 3 for +<number> of <id> 404"
        );
        assert_eq!(redacted("took 1234 ms"), "took 1234 ms");
    }
}
