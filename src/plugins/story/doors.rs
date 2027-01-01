//! What other programs ask in a story, and the commands of a plugin. The
//! listener's own checks run; only the socket is left out.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use http::{Request, Response};
use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use serde::Deserialize;
use serde_json::{Value, json};

use super::super::doors::run;
use super::super::doors::server::Gate;
use super::super::types::{Account, CliEnd};
use super::{PATIENCE, Story, calls};

const TOKEN: &str = "the-token-of-the-story-and-of-no-one-else";
const WRONG: &str = "some-token-that-was-never-given-to-anyone";
/// Between the parts of a form.
const EDGE: &str = "parlo-story";

/// Another program asks a listener.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Asks {
    /// The plugin's only one when it is left out.
    #[serde(default)]
    pub listener: Option<String>,
    #[serde(default = "get")]
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub token: Token,
    #[serde(default)]
    pub json: Option<Value>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub form: Option<Vec<Part>>,
    /// How [`Answered`] and [`Leaves`] name it.
    #[serde(default)]
    pub id: Option<String>,
    /// The story goes on while it waits.
    #[serde(default)]
    pub open: bool,
    /// What a later step needs, by the name it uses: a field of the answer, or
    /// a header.
    #[serde(default)]
    pub keep: BTreeMap<String, String>,
    #[serde(default)]
    pub status: Option<u16>,
    #[serde(default)]
    pub answer: Option<Value>,
    #[serde(default)]
    pub answer_headers: BTreeMap<String, String>,
    /// What the answer must not say.
    #[serde(default)]
    pub lacks: Vec<String>,
}

fn get() -> String {
    "GET".to_owned()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Token {
    #[default]
    Right,
    Wrong,
    None,
}

/// A part of a form: a text, or a made-up file of this name.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub name: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub mime: Option<String>,
}

/// The answer of one that was left open.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Answered {
    pub id: String,
    #[serde(default)]
    pub status: Option<u16>,
    #[serde(default)]
    pub answer: Option<Value>,
    #[serde(default)]
    pub answer_headers: BTreeMap<String, String>,
}

/// The user runs a command of the plugin's, and all its input is there.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Runs {
    pub command: String,
    #[serde(default)]
    pub args: run::Args,
    /// A line each; what is no text is written as JSON.
    #[serde(default)]
    pub input: Vec<Value>,
    #[serde(default)]
    pub output: Vec<Value>,
    #[serde(default)]
    pub exit: u8,
    /// Part of what it says on standard error.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unread {
    #[serde(default)]
    pub chat: Option<String>,
    pub count: u32,
}

/// What WhatsApp says of a number. The others are on it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Number {
    pub number: String,
    pub on_whatsapp: bool,
}

struct Said {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// What an [`Asks`] or an [`Answered`] expects.
struct Expected<'a> {
    status: Option<u16>,
    answer: Option<&'a Value>,
    headers: &'a BTreeMap<String, String>,
}

/// Who asked, and what later steps use of the answers.
pub(super) struct Outside {
    runtime: tokio::runtime::Runtime,
    open: HashMap<String, tokio::task::JoinHandle<Said>>,
    kept: HashMap<String, String>,
}

impl Outside {
    pub(super) fn new() -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("parlo-story")
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self {
            runtime,
            open: HashMap::new(),
            kept: HashMap::new(),
        })
    }

    /// Whether somebody waits for an answer.
    pub(super) fn is_open(&self) -> bool {
        self.open.values().any(|asked| !asked.is_finished())
    }
}

impl Asks {
    fn expected(&self) -> Expected<'_> {
        Expected {
            status: self.status,
            answer: self.answer.as_ref(),
            headers: &self.answer_headers,
        }
    }

    fn request(
        &self,
        kept: &HashMap<String, String>,
        host: &str,
    ) -> Result<Request<Full<Bytes>>, String> {
        let fill = |text: &str| filled(text, kept);
        let mut request = Request::builder()
            .method(self.method.as_str())
            .uri(fill(&self.path));
        let named = |name: &str| {
            self.headers
                .keys()
                .any(|key| key.eq_ignore_ascii_case(name))
        };
        if !named("host") {
            request = request.header("host", host);
        }
        let token = match self.token {
            Token::Right => Some(TOKEN),
            Token::Wrong => Some(WRONG),
            Token::None => None,
        };
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        for (name, value) in &self.headers {
            request = request.header(name.as_str(), fill(value));
        }
        let (kind, body) = match (&self.json, &self.text, &self.form) {
            (Some(json), None, None) => {
                let mut json = json.clone();
                fill_all(&mut json, kept);
                (Some("application/json".to_owned()), json.to_string())
            }
            (None, Some(text), None) => (Some("text/plain".to_owned()), fill(text)),
            (None, None, Some(form)) => {
                let kind = format!("multipart/form-data; boundary={EDGE}");
                (Some(kind), multipart(form))
            }
            (None, None, None) => (None, String::new()),
            _ => return Err("it has one of `json`, `text` and `form`".to_owned()),
        };
        if let Some(kind) = kind.filter(|_| !named("content-type")) {
            request = request.header("content-type", kind);
        }
        if !body.is_empty() {
            request = request.header("content-length", body.len());
        }
        let request = request.body(Full::new(Bytes::from(body)));
        request.map_err(|error| format!("it is no request: {error}"))
    }
}

fn multipart(form: &[Part]) -> String {
    let mut body = String::new();
    for part in form {
        let name = match &part.file {
            Some(file) => format!("name=\"{}\"; filename=\"{file}\"", part.name),
            None => format!("name=\"{}\"", part.name),
        };
        body.push_str(&format!(
            "--{EDGE}\r\ncontent-disposition: form-data; {name}\r\n"
        ));
        if let Some(mime) = &part.mime {
            body.push_str(&format!("content-type: {mime}\r\n"));
        }
        let text = part.text.as_deref().or(part.file.as_deref());
        body.push_str(&format!("\r\n{}\r\n", text.unwrap_or_default()));
    }
    body.push_str(&format!("--{EDGE}--\r\n"));
    body
}

/// `{name}` of what was kept.
fn filled(text: &str, kept: &HashMap<String, String>) -> String {
    let mut text = text.to_owned();
    for (name, value) in kept {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    text
}

fn fill_all(value: &mut Value, kept: &HashMap<String, String>) {
    match value {
        Value::String(text) => *text = filled(text, kept),
        Value::Array(items) => items.iter_mut().for_each(|item| fill_all(item, kept)),
        Value::Object(fields) => fields.values_mut().for_each(|field| fill_all(field, kept)),
        _ => {}
    }
}

/// Whether `found` has all that `wanted` says. An array may go on.
fn holds(found: &Value, wanted: &Value) -> bool {
    match (found, wanted) {
        (Value::Object(found), Value::Object(wanted)) => wanted
            .iter()
            .all(|(key, wanted)| found.get(key).is_some_and(|found| holds(found, wanted))),
        (Value::Array(found), Value::Array(wanted)) => {
            found.len() >= wanted.len() && found.iter().zip(wanted).all(|(f, w)| holds(f, w))
        }
        (Value::Number(found), Value::Number(wanted)) => found.as_f64() == wanted.as_f64(),
        _ => found == wanted,
    }
}

impl Said {
    fn header(&self, name: &str) -> Option<&str> {
        let mut headers = self.headers.iter();
        let known = headers.find(|(known, _)| known.eq_ignore_ascii_case(name));
        known.map(|(_, value)| value.as_str())
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json(&self) -> Option<Value> {
        let kind = self.header("content-type").unwrap_or_default();
        if !kind.starts_with("text/event-stream") {
            return serde_json::from_slice(&self.body).ok();
        }
        let text = self.text();
        let mut lines = text.lines().filter_map(|line| line.strip_prefix("data:"));
        // The first event may only say that it goes on.
        lines.find_map(|line| serde_json::from_str(line.trim()).ok())
    }

    fn is(&self, expected: &Expected<'_>) -> Result<(), String> {
        let found = || format!("found {} with {}", self.status, self.text());
        if expected.status.is_some_and(|status| status != self.status) {
            return Err(format!("expected {:?}, {}", expected.status, found()));
        }
        let same = match expected.answer {
            None => true,
            Some(Value::String(part)) => self.text().contains(part.as_str()),
            Some(wanted) => self.json().is_some_and(|json| holds(&json, wanted)),
        };
        if !same {
            return Err(format!("expected {:?}, {}", expected.answer, found()));
        }
        for (name, wanted) in expected.headers {
            let known = self.header(name);
            if known != Some(wanted.as_str()) {
                return Err(format!("expected {name}: {wanted}, found {known:?}"));
            }
        }
        Ok(())
    }

    /// A field of the answer, `a.b` for one inside another, or a header.
    fn part(&self, name: &str) -> Option<String> {
        let json = self.json();
        let field = json.as_ref().and_then(|json| {
            name.split('.')
                .try_fold(json, |at, key| match key.parse::<usize>() {
                    Ok(number) if at.is_array() => at.get(number),
                    _ => at.get(key),
                })
        });
        match field {
            Some(Value::String(text)) => Some(text.clone()),
            Some(value) => Some(value.to_string()),
            None => self.header(name).map(str::to_owned),
        }
    }
}

/// The folder a story grants, as a program names it.
pub(super) fn named_folder(folder: &Path) -> (String, String) {
    let path = calls::granted(folder);
    let path = path.canonicalize().unwrap_or(path);
    let path = path.to_string_lossy();
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    ("files".to_owned(), path.to_owned())
}

impl Story {
    fn gate(&self, asks: &Asks) -> Result<Gate, String> {
        let live = self.shared.live(&self.plugin).ok_or("the plugin is off")?;
        let mut listeners = live.manifest.listeners.iter();
        let named = |id: &str| asks.listener.as_deref().is_none_or(|known| known == id);
        let listener = listeners.find(|known| named(&known.id));
        let listener = listener.ok_or("the plugin has no such listener")?.clone();
        let bound = (std::net::Ipv4Addr::LOCALHOST, listener.port).into();
        let token = Some(TOKEN.to_owned().into());
        Ok(Gate::new(
            &self.shared,
            &self.plugin,
            listener,
            bound,
            token,
        ))
    }

    pub(super) fn asks(&mut self, asks: &Asks) -> Result<(), String> {
        let gate = self.gate(asks)?;
        let host = gate.bound().to_string();
        let mut kept = self.outside.kept.clone();
        kept.extend([named_folder(&self.folder)]);
        let request = asks.request(&kept, &host)?;
        let task = self
            .outside
            .runtime
            .spawn(async move { said(gate.answer(request).await).await });
        let id = asks.id.clone().unwrap_or_default();
        self.outside.open.insert(id.clone(), task);
        if asks.open {
            return Ok(());
        }
        let said = self.said_to(&id)?;
        said.is(&asks.expected())?;
        let text = said.text();
        if let Some(said) = asks.lacks.iter().find(|part| text.contains(part.as_str())) {
            return Err(format!("the answer has {said:?}: {text}"));
        }
        for (name, of) in &asks.keep {
            let part = said.part(of);
            let part = part.ok_or_else(|| format!("there is no {of:?} in the answer"))?;
            self.outside.kept.insert(name.clone(), part);
        }
        Ok(())
    }

    pub(super) fn answered(&mut self, answered: &Answered) -> Result<(), String> {
        self.said_to(&answered.id)?.is(&Expected {
            status: answered.status,
            answer: answered.answer.as_ref(),
            headers: &answered.answer_headers,
        })
    }

    /// Whoever asked hangs up.
    pub(super) fn hangs_up(&mut self, id: &str) -> Result<(), String> {
        let open = self.outside.open.remove(id);
        let open = open.ok_or_else(|| format!("nobody {id:?} waits"))?;
        open.abort();
        // What it was in is gone before the next step.
        self.until(PATIENCE, "it did not end", |_| Ok(open.is_finished()))
    }

    fn said_to(&mut self, id: &str) -> Result<Said, String> {
        let task = self.outside.open.remove(id);
        let task = task.ok_or_else(|| format!("nobody {id:?} waits"))?;
        self.until(PATIENCE, "nobody answered", |_| Ok(task.is_finished()))?;
        let said = self.outside.runtime.block_on(task);
        said.map_err(|error| error.to_string())
    }

    pub(super) fn runs_command(&mut self, runs: &Runs) -> Result<(), String> {
        let live = self.shared.live(&self.plugin).ok_or("the plugin is off")?;
        let word = [runs.command.clone()];
        let mut entries = live.manifest.cli.iter();
        let entry = entries.find(|entry| {
            let names = [Some(entry.command.as_str()), entry.alias.as_deref()];
            run::is_for(&names.into_iter().flatten().collect::<Vec<_>>(), &word)
        });
        let entry = entry.ok_or("the plugin has no such command")?.clone();
        // Only the accounts it names are open, or the one used last.
        let all = self.shared.known_accounts();
        let named = entry.args.iter().filter(|arg| arg.opens_accounts);
        let named: Vec<&String> = named
            .flat_map(|arg| runs.args.get(&arg.name).into_iter().flatten())
            .collect();
        self.shared.set_accounts(opened(&all, &named)?);
        let ended = self.run_to_end(&live, &entry, runs);
        self.shared.set_accounts(all);
        ended
    }

    fn run_to_end(
        &mut self,
        live: &Arc<super::super::host::Live>,
        entry: &super::super::manifest::doors::Entry,
        runs: &Runs,
    ) -> Result<(), String> {
        let mut kept = self.outside.kept.clone();
        kept.extend([named_folder(&self.folder)]);
        let mut typed = String::new();
        for line in &runs.input {
            let mut line = line.clone();
            fill_all(&mut line, &kept);
            match line {
                Value::String(line) => typed.push_str(&line),
                line => typed.push_str(&line.to_string()),
            }
            typed.push('\n');
        }
        let input =
            futures_util::stream::iter(Some(typed.into_bytes()).filter(|all| !all.is_empty()));
        let (output, mut written) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
        let args = runs.args.clone();
        let started = self
            .shared
            .run_command(live, entry, args, Box::pin(input), output);
        let (asked, answered) = started.map_err(|error| error.message)?;
        let done = self.outside.runtime.spawn(async move {
            let read = async {
                let mut all = Vec::new();
                while let Some(piece) = written.recv().await {
                    all.extend(piece);
                }
                all
            };
            let end = async {
                let end = answered.await;
                // Nobody reads its input any more, nor waits for its output.
                drop(asked);
                end
            };
            tokio::join!(end, read)
        });
        self.until(PATIENCE, "it did not end", |_| Ok(done.is_finished()))?;
        let done = self.outside.runtime.block_on(done);
        let (end, written) = done.map_err(|error| error.to_string())?;
        let end = end.map_err(|_| "the plugin did not answer".to_owned())?;
        let end = end.map_err(|error| error.message)?;
        let end: CliEnd = serde_json::from_str(&end).map_err(|error| error.to_string())?;
        let error = end.error.as_ref().map(|error| self.words(error));
        let written = String::from_utf8_lossy(&written).into_owned();
        let found = || format!("found {} with {error:?} and {written}", end.exit);
        if end.exit != runs.exit {
            return Err(format!("expected {}, {}", runs.exit, found()));
        }
        if let Some(wanted) = &runs.error
            && !error
                .as_ref()
                .is_some_and(|error| error.contains(wanted.as_str()))
        {
            return Err(format!("expected {wanted:?}, {}", found()));
        }
        // What takes longer is answered later: each line has its own, wherever.
        let mut lines: Vec<&str> = written.lines().collect();
        let mut all = lines.len() == runs.output.len();
        for wanted in &runs.output {
            let is = |line: &&str| match wanted {
                Value::String(wanted) => line.contains(wanted.as_str()),
                wanted => serde_json::from_str(line).is_ok_and(|line| holds(&line, wanted)),
            };
            match lines.iter().position(is) {
                Some(at) => drop(lines.remove(at)),
                None => all = false,
            }
        }
        if !all {
            return Err(format!("expected {}, {}", json!(runs.output), found()));
        }
        Ok(())
    }

    pub(super) fn unread(&mut self, unread: &Unread) -> Result<(), String> {
        let mut found = 0;
        self.until(PATIENCE, "", |story| {
            found = story.chat(&story.chat_id(unread.chat.as_deref()))?.unread;
            Ok(found == unread.count)
        })
        .map_err(|_| format!("expected {}, found {found}", unread.count))
    }
}

fn opened(all: &[Account], named: &[&String]) -> Result<Vec<Account>, String> {
    if named.is_empty() {
        return Ok(all
            .iter()
            .filter(|account| account.default)
            .cloned()
            .collect());
    }
    let mut opened: Vec<Account> = Vec::new();
    for name in named {
        let known = all.iter().find(|account| account.account == **name);
        let known = known.ok_or_else(|| format!("there is no account {name:?}"))?;
        opened.push(Account {
            default: opened.is_empty(),
            ..known.clone()
        });
    }
    Ok(opened)
}

async fn said(answer: Response<Full<Bytes>>) -> Said {
    let (parts, body) = answer.into_parts();
    let headers = parts.headers.iter().map(|(name, value)| {
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        (name.as_str().to_owned(), value)
    });
    Said {
        status: parts.status.as_u16(),
        headers: headers.collect(),
        body: match body.collect().await {
            Ok(body) => body.to_bytes().to_vec(),
            Err(never) => match never {},
        },
    }
}
