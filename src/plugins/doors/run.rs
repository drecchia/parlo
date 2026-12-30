//! A command of a plugin: what was typed for it, and its run.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use super::super::engine::Kind;
use super::super::host::{Live, Shared};
use super::super::manifest::doors::Entry;
use super::super::runtime::Flow;
use super::super::types::{CliRun, Error};
use super::{Answered, Asked};

/// The values of each argument, by its name.
pub type Args = BTreeMap<String, Vec<String>>;

/// What was typed for a command.
#[derive(Debug, PartialEq, Eq)]
pub enum Typed {
    Run(Args),
    Help,
}

/// Whether these words, without the program's, ask for the command.
pub fn is_for(names: &[&str], words: &[String]) -> bool {
    names.iter().any(|name| {
        if name.starts_with("--") {
            words.iter().any(|word| word == name)
        } else {
            words.first().is_some_and(|word| word == name)
        }
    })
}

/// Reads the words after the program's name.
pub fn read(entry: &Entry, words: &[String]) -> Result<Typed, String> {
    let mut args = Args::new();
    let mut words = words.iter().enumerate();
    while let Some((at, word)) = words.next() {
        let is_command = (at == 0 && *word == entry.command) || Some(word) == entry.alias.as_ref();
        if is_command || matches!(word.as_str(), "--verbose" | "-v") {
            continue;
        }
        if matches!(word.as_str(), "--help" | "-h") {
            return Ok(Typed::Help);
        }
        let (name, value) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (word.as_str(), None),
        };
        let arg = entry.args.iter().find(|arg| {
            name.strip_prefix("--") == Some(&arg.name) || arg.alias.as_deref() == Some(name)
        });
        let Some(arg) = arg else {
            return Err(format!("unexpected argument {word:?}; see --help"));
        };
        let known = args.entry(arg.name.clone()).or_default();
        let given = match (&arg.value, value) {
            (None, None) => None,
            (None, Some(_)) => return Err(format!("{name} takes no value")),
            (Some(_), Some(value)) => Some(value),
            (Some(what), None) => match words.next() {
                Some((_, value)) => Some(value.clone()),
                None => return Err(format!("{name} needs a value: <{what}>")),
            },
        };
        if !known.is_empty() && !arg.repeat {
            return Err(format!("{name} can be given once"));
        }
        known.extend(given);
    }
    Ok(Typed::Run(args))
}

pub fn help(entry: &Entry) -> String {
    let mut text = format!(
        "{}\n\nUsage: parlo {} [OPTIONS]\n\nOptions:\n",
        entry.about, entry.command
    );
    for arg in &entry.args {
        let value = arg.value.as_ref().map(|what| format!(" <{what}>"));
        let often = if arg.repeat { " (more than once)" } else { "" };
        let value = value.unwrap_or_default();
        let _ = writeln!(text, "  --{}{value}{often}", arg.name);
    }
    text.push_str("  -v, --verbose\n  -h, --help\n");
    text
}

impl Shared {
    /// Has the plugin run its command.
    pub(in crate::plugins) fn run_command(
        self: &Arc<Self>,
        live: &Arc<Live>,
        entry: &Entry,
        args: Args,
        input: Flow,
        output: tokio::sync::mpsc::Sender<Vec<u8>>,
    ) -> Result<(Asked, Answered), Error> {
        let run = CliRun {
            entry: entry.id.clone(),
            args,
        };
        let payload = serde_json::to_value(run).unwrap_or_default();
        self.ask(live, Kind::Cli, payload, input, Some(output))
    }
}

/// What is typed or piped, as a guest reads it.
pub fn flow(mut pieces: tokio::sync::mpsc::Receiver<Vec<u8>>) -> Flow {
    Box::pin(futures_util::stream::poll_fn(move |cx| {
        pieces.poll_recv(cx)
    }))
}

#[cfg(test)]
mod tests {
    use super::super::super::manifest::doors::Arg;
    use super::*;

    fn entry() -> Entry {
        let arg = |name: &str, value: Option<&str>, repeat| Arg {
            name: name.into(),
            alias: (name == "account").then(|| "--mcp-account".into()),
            value: value.map(str::to_owned),
            repeat,
            opens_accounts: name == "account",
        };
        Entry {
            id: "mcp".into(),
            command: "mcp".into(),
            alias: Some("--mcp".into()),
            about: "Serve MCP.".into(),
            args: vec![
                arg("account", Some("ACCOUNT"), true),
                arg("name", Some("NAME"), false),
                arg("quiet", None, false),
            ],
        }
    }

    fn typed(words: &str) -> Result<Typed, String> {
        let words: Vec<String> = words.split(' ').map(str::to_owned).collect();
        read(&entry(), &words)
    }

    fn args(known: &[(&str, &[&str])]) -> Typed {
        let owned = |values: &[&str]| values.iter().map(|&value| value.to_owned()).collect();
        let args = known
            .iter()
            .map(|(name, values)| ((*name).to_owned(), owned(values)));
        Typed::Run(args.collect())
    }

    #[test]
    fn the_old_and_the_new_way_to_type_it_ask_the_same() {
        let two = args(&[("account", &["1", "2"])]);
        assert_eq!(typed("mcp --account 1 --account=2").unwrap(), two);
        assert_eq!(typed("--mcp-account 1 --mcp --mcp-account 2").unwrap(), two);
        assert_eq!(typed("mcp -v --quiet").unwrap(), args(&[("quiet", &[])]));
        assert_eq!(typed("mcp --help").unwrap(), Typed::Help);
        // A value is never taken for the command.
        let named = args(&[("name", &["--mcp"])]);
        assert_eq!(typed("mcp --name --mcp").unwrap(), named);
    }

    #[test]
    fn what_the_command_does_not_know_is_refused() {
        for words in [
            "mcp more",
            "mcp mcp",
            "mcp --port 1",
            "mcp --account",
            "mcp --quiet=yes",
            "mcp --name a --name b",
        ] {
            assert!(typed(words).is_err(), "{words}");
        }
    }

    #[test]
    fn a_command_is_the_first_word_and_an_older_name_any() {
        let words = |text: &str| -> Vec<String> { text.split(' ').map(str::to_owned).collect() };
        let names = ["mcp", "--mcp"];
        assert!(is_for(&names, &words("mcp --account 1")));
        assert!(is_for(&names, &words("--mcp-account 1 --mcp")));
        assert!(!is_for(&names, &words("--start-hidden mcp")));
        assert!(!is_for(&names, &words("+5511987654321")));
    }
}
