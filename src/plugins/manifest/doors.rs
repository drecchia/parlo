//! How other programs reach a plugin: an address it answers at, and commands of
//! Parlo's own command line.

use std::collections::BTreeMap;

use super::{Problem, Table, is_segment};

/// Doors of one kind a plugin may have.
const MOST: usize = 4;
/// The largest body a listener may take.
const BODY: i64 = 1 << 30;
/// Characters of a text in a refusal.
const WORDS: usize = 2_000;
/// Why the host turns a request away, as the manifest names it.
pub const REFUSALS: [&str; 4] = ["unauthorized", "forbidden", "too-large", "unavailable"];
/// What the command line has already.
const TAKEN: [&str; 5] = ["help", "plugin", "quit", "reload-themes", "version"];
const TAKEN_FLAGS: [&str; 6] = [
    "--apply-update",
    "--help",
    "--start-hidden",
    "--update",
    "--verbose",
    "--version",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    pub id: String,
    /// What the page calls it; the plugin's name without one.
    pub label: Option<String>,
    /// Until the user picks another.
    pub port: u16,
    pub body_max: u64,
    /// The method and the path of what needs no token, without the slashes at
    /// its ends.
    pub public: Vec<(String, String)>,
    /// Pages that may ask, beside the listener's own address.
    pub origins: Vec<String>,
    /// The user may do without the token, for this computer only.
    pub waivable: bool,
    pub links: Vec<Link>,
    /// What to type elsewhere to reach it, with `{url}` for the first link.
    pub help: Option<String>,
    pub refusal: Refusal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub label: String,
    pub path: String,
}

/// How a request the host turns away is answered, in the shape of the API.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refusal {
    /// With `{code}` and `{message}`.
    pub body: Option<String>,
    pub content_type: Option<String>,
    pub codes: BTreeMap<String, String>,
    pub messages: BTreeMap<String, String>,
}

/// A command of Parlo's command line that a plugin answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub command: String,
    /// `--mcp` for a program that knows it by an older name.
    pub alias: Option<String>,
    pub about: String,
    pub args: Vec<Arg>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arg {
    pub name: String,
    pub alias: Option<String>,
    /// What stands for its value in the help; one without is a flag.
    pub value: Option<String>,
    pub repeat: bool,
    /// Its values are accounts, and only those are opened.
    pub opens_accounts: bool,
}

fn id(entry: &Table<'_>, known: &[&str]) -> Result<String, Problem> {
    let id = entry.text("id")?;
    if !is_segment(id) || id.len() > 64 {
        return Err(entry.problem(
            "id",
            format!("{id:?} is not an id: use a-z, 0-9 and `-`, 64 characters at most"),
        ));
    }
    if known.contains(&id) {
        return Err(entry.problem("id", format!("there is already an entry {id:?}")));
    }
    Ok(id.to_owned())
}

fn enough(entry: &Table<'_>, known: usize) -> Result<(), Problem> {
    if known >= MOST {
        return Err(entry.problem("id", format!("a plugin has at most {MOST} of these")));
    }
    Ok(())
}

/// What a header or an address can hold as it is.
fn is_plain(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_graphic())
}

pub(super) fn listener(entry: &Table<'_>, known: &[Listener]) -> Result<Listener, Problem> {
    entry.only(&[
        "id", "label", "port", "body-max", "public", "origins", "token", "links", "help",
        "refusal", "optional",
    ])?;
    enough(entry, known.len())?;
    let ids: Vec<&str> = known.iter().map(|known| known.id.as_str()).collect();
    let port = entry.integer("port")?;
    let port = port
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port >= 1024)
        .ok_or_else(|| entry.problem("port", "name a port from 1024 to 65535"))?;
    let body_max = match entry.integer("body-max")? {
        Some(most @ 1..=BODY) => most as u64,
        _ => {
            return Err(entry.problem(
                "body-max",
                format!("say how large a request may be, from 1 to {BODY} bytes"),
            ));
        }
    };
    let mut public = Vec::new();
    if entry.get("public").is_some() {
        for route in entry.strings("public")? {
            let found = route.split_once(' ').filter(|(method, path)| {
                matches!(
                    *method,
                    "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "PATCH"
                ) && path.starts_with('/')
                    && is_plain(path)
                    && !path.contains(['*', '?', '#', '%'])
            });
            let Some((method, path)) = found else {
                return Err(entry.problem(
                    "public",
                    format!("{route:?} is not a method and a path: write them as \"GET /health\", without a wildcard"),
                ));
            };
            public.push((method.to_owned(), path.trim_matches('/').to_owned()));
        }
    }
    let mut origins = Vec::new();
    if entry.get("origins").is_some() {
        for origin in entry.strings("origins")? {
            let host = ["https://", "http://"]
                .iter()
                .find_map(|scheme| origin.strip_prefix(scheme));
            if !host.is_some_and(|host| {
                !host.is_empty() && is_plain(host) && !host.contains(['/', '*', '?', '#', '@'])
            }) {
                return Err(entry.problem(
                    "origins",
                    format!("{origin:?} is not the address of one site: write it as \"https://example.com\"; `*` is refused"),
                ));
            }
            origins.push(origin.to_ascii_lowercase());
        }
    }
    let waivable = match entry.optional_text("token")? {
        None => false,
        Some("waivable") => true,
        Some(other) => {
            return Err(entry.unknown("token", format!("value {other:?}"), ["waivable"]));
        }
    };
    let mut links = Vec::new();
    if entry.get("links").is_some() {
        for link in entry.tables("links")? {
            link.only(&["label", "path"])?;
            let path = link.text("path")?;
            if !path.starts_with('/') || !is_plain(path) {
                return Err(link.problem("path", format!("{path:?} is not a path")));
            }
            links.push(Link {
                label: link.line("label", 60)?,
                path: path.to_owned(),
            });
        }
    }
    let help = match entry.table("help")? {
        None => None,
        Some(help) => {
            help.only(&["key"])?;
            Some(help.line("key", 300)?)
        }
    };
    if help.is_some() && links.is_empty() {
        return Err(entry.problem("help", "`{url}` in it is the first link: add `links`"));
    }
    Ok(Listener {
        id: id(entry, &ids)?,
        label: match entry.get("label") {
            None => None,
            Some(_) => Some(entry.line("label", 60)?),
        },
        port,
        body_max,
        public,
        origins,
        waivable,
        links,
        help,
        refusal: refusal(entry)?,
    })
}

fn refusal(entry: &Table<'_>) -> Result<Refusal, Problem> {
    let Some(table) = entry.table("refusal")? else {
        return Ok(Refusal::default());
    };
    table.only(&["body", "content-type", "codes", "messages"])?;
    let words = |table: &Table<'_>, key: &str| -> Result<Option<String>, Problem> {
        let Some(text) = table.optional_text(key)? else {
            return Ok(None);
        };
        if text.is_empty() || text.len() > WORDS || text.chars().any(char::is_control) {
            return Err(table.problem(key, format!("one line, {WORDS} bytes at most")));
        }
        Ok(Some(text.to_owned()))
    };
    let named = |key: &str| -> Result<BTreeMap<String, String>, Problem> {
        let Some(table) = table.table(key)? else {
            return Ok(BTreeMap::new());
        };
        table.only(&REFUSALS)?;
        let mut named = BTreeMap::new();
        for name in REFUSALS {
            if let Some(text) = words(&table, name)? {
                named.insert(name.to_owned(), text);
            }
        }
        Ok(named)
    };
    let content_type = table.optional_text("content-type")?;
    if let Some(odd) = content_type.filter(|text| {
        text.is_empty()
            || !text
                .bytes()
                .all(|byte| byte == b' ' || byte.is_ascii_graphic())
    }) {
        return Err(table.problem("content-type", format!("{odd:?} is not a media type")));
    }
    Ok(Refusal {
        body: words(&table, "body")?,
        content_type: content_type.map(str::to_owned),
        codes: named("codes")?,
        messages: named("messages")?,
    })
}

fn is_command(name: &str) -> bool {
    is_segment(name) && name.len() <= 32
}

/// `--name`, and none of Parlo's own.
fn is_flag(flag: &str) -> bool {
    flag.strip_prefix("--").is_some_and(is_command)
        && !flag.starts_with("--demo")
        && !TAKEN_FLAGS.contains(&flag)
}

pub(super) fn entry(entry: &Table<'_>, known: &[Entry]) -> Result<Entry, Problem> {
    entry.only(&["id", "command", "alias", "about", "args", "optional"])?;
    enough(entry, known.len())?;
    let ids: Vec<&str> = known.iter().map(|known| known.id.as_str()).collect();
    let command = entry.text("command")?;
    if !is_command(command) || TAKEN.contains(&command) {
        return Err(entry.problem(
            "command",
            format!("{command:?} cannot be a command: use a-z, 0-9 and `-`, and no word Parlo has"),
        ));
    }
    let alias = |table: &Table<'_>| -> Result<Option<String>, Problem> {
        match table.optional_text("alias")? {
            Some(alias) if !is_flag(alias) => Err(table.problem(
                "alias",
                format!("{alias:?} cannot be an alias: write it as \"--name\", and none Parlo has"),
            )),
            alias => Ok(alias.map(str::to_owned)),
        }
    };
    let own = alias(entry)?;
    let twice = known
        .iter()
        .any(|known| known.command == command || own.is_some() && known.alias == own);
    if twice {
        return Err(entry.problem("command", "another entry of the plugin has this command"));
    }
    let mut args: Vec<Arg> = Vec::new();
    if entry.get("args").is_some() {
        for arg in entry.tables("args")? {
            arg.only(&["name", "alias", "value", "repeat", "opens"])?;
            let name = arg.text("name")?;
            if !is_command(name) || name == "help" || args.iter().any(|known| known.name == name) {
                return Err(arg.problem("name", format!("{name:?} cannot be an argument here")));
            }
            let value = match arg.get("value") {
                None => None,
                Some(_) => Some(arg.line("value", 30)?),
            };
            let opens_accounts = match arg.optional_text("opens")? {
                None => false,
                Some("account") if value.is_some() => true,
                Some("account") => {
                    return Err(arg.problem("opens", "the account is its value: add `value`"));
                }
                Some(other) => {
                    return Err(arg.unknown("opens", format!("value {other:?}"), ["account"]));
                }
            };
            args.push(Arg {
                name: name.to_owned(),
                alias: alias(&arg)?,
                value,
                repeat: arg.flag("repeat")?.unwrap_or(false),
                opens_accounts,
            });
        }
    }
    Ok(Entry {
        id: id(entry, &ids)?,
        command: command.to_owned(),
        alias: own,
        about: entry.line("about", 200)?,
        args,
    })
}
