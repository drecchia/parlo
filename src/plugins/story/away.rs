//! What stands in for the network and for programs, and what a script says of
//! the requests and commands a plugin made.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::super::exits::secrets::Entry;
use super::super::host::exits::Elsewhere;
use super::super::host::lock;
use super::super::manifest::{Setting, SettingType};
use super::super::types::{Argument, Body, Error, Fetch, Fetched, FormField, Ran, Run, code};
use super::script::Script;

/// What a server answers.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Http {
    pub status: u16,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub body: String,
}

/// What a program answers.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Process {
    #[serde(default)]
    pub exit: Option<i64>,
    #[serde(default)]
    pub stdout: String,
    #[serde(default)]
    pub stderr: String,
}

/// A request that was made. What is left out is not looked at, and neither is
/// what else a form or a JSON object has.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Asked {
    /// What the setting holds.
    pub url: String,
    #[serde(default)]
    pub method: Option<String>,
    /// A file is its name.
    #[serde(default)]
    pub form: Option<Map<String, Value>>,
    #[serde(default)]
    pub json: Option<Value>,
    #[serde(default)]
    pub headers: Option<Map<String, Value>>,
}

/// A command that was run; a file is its text.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ordered {
    pub command: String,
    #[serde(default)]
    pub args: Option<Vec<String>>,
}

#[derive(Default)]
pub struct Away {
    http: Mutex<VecDeque<Http>>,
    processes: Mutex<VecDeque<Process>>,
    fetched: Mutex<Vec<Value>>,
    ran: Mutex<Vec<(String, Vec<String>)>>,
    env: BTreeMap<String, String>,
}

impl Away {
    pub fn new(script: &Script) -> Arc<Self> {
        Arc::new(Self {
            http: Mutex::new(script.http.iter().cloned().collect()),
            processes: Mutex::new(script.processes.iter().cloned().collect()),
            env: script.env.clone(),
            ..Self::default()
        })
    }

    /// Whether the requests made so far are these; else what they were.
    pub fn fetched(&self, wanted: &[Asked]) -> Result<(), String> {
        let made = lock(&self.fetched);
        let same = made.len() == wanted.len()
            && made.iter().zip(wanted).all(|(made, wanted)| {
                let mut asks = Map::from_iter([("url".to_owned(), json!(wanted.url))]);
                let parts = [
                    ("method", wanted.method.as_ref().map(|method| json!(method))),
                    ("form", wanted.form.as_ref().map(|form| json!(form))),
                    ("json", wanted.json.clone()),
                    ("headers", wanted.headers.as_ref().map(|all| json!(all))),
                ];
                for (name, value) in parts {
                    asks.extend(value.map(|value| (name.to_owned(), value)));
                }
                holds(made, &Value::Object(asks))
            });
        if same {
            Ok(())
        } else {
            Err(format!("found {}", Value::from(made.clone())))
        }
    }

    pub fn ran(&self, wanted: &[Ordered]) -> Result<(), String> {
        let made = lock(&self.ran);
        let same = made.len() == wanted.len()
            && made.iter().zip(wanted).all(|((command, args), wanted)| {
                *command == wanted.command
                    && wanted.args.as_ref().is_none_or(|wanted| wanted == args)
            });
        if same {
            Ok(())
        } else {
            Err(format!("found {made:?}"))
        }
    }
}

/// Whether `found` has all that `wanted` says.
fn holds(found: &Value, wanted: &Value) -> bool {
    match (found, wanted) {
        (Value::Object(found), Value::Object(wanted)) => wanted
            .iter()
            .all(|(key, wanted)| found.get(key).is_some_and(|found| holds(found, wanted))),
        (Value::Array(found), Value::Array(wanted)) => {
            found.len() == wanted.len() && found.iter().zip(wanted).all(|(f, w)| holds(f, w))
        }
        // JSON in a field of a form.
        (Value::String(text), Value::Object(_) | Value::Array(_)) => {
            serde_json::from_str(text).is_ok_and(|found| holds(&found, wanted))
        }
        _ => found == wanted,
    }
}

impl Elsewhere for Away {
    fn variable(&self, name: &str) -> Option<String> {
        self.env.get(name).cloned()
    }

    fn fetch(&self, url: &str, asked: Fetch) -> Result<Fetched, Error> {
        let mut made = json!({
            "url": url, "method": asked.method, "headers": asked.headers,
        });
        match asked.body {
            Some(Body::Json { json }) => made["json"] = json,
            Some(Body::Text { text, .. }) => made["text"] = text.into(),
            Some(Body::Form { form }) => {
                let fields = form.into_iter().map(|field| match field {
                    FormField::Text { name, text, .. } => (name, Value::from(text)),
                    FormField::File {
                        name, file_name, ..
                    } => (name, Value::from(file_name)),
                });
                made["form"] = Value::Object(fields.collect());
            }
            None => {}
        }
        lock(&self.fetched).push(made);
        let answer = lock(&self.http).pop_front().ok_or_else(|| {
            Error::new(code::UNREACHABLE, "[[http]] has no answer left").retryable()
        })?;
        Ok(Fetched {
            status: answer.status,
            content_type: answer.content_type,
            body: answer.body,
        })
    }

    fn run(&self, asked: Run) -> Result<Ran, Error> {
        let args = asked.args.into_iter().map(|argument| match argument {
            Argument::Text(text) | Argument::File { file: text } => text,
        });
        lock(&self.ran).push((asked.command, args.collect()));
        let answer = lock(&self.processes)
            .pop_front()
            .ok_or_else(|| Error::new(code::NOT_FOUND, "[[processes]] has no answer left"))?;
        Ok(Ran {
            exit: answer.exit,
            stdout: answer.stdout,
            stderr: answer.stderr,
        })
    }
}

/// Takes the addresses out of what a script says of a setting: what is left is
/// saved, and each address goes to the keyring.
pub fn apart(plugin: &str, setting: &Setting, value: &mut Value) -> Vec<(Entry, String)> {
    let mut secrets = Vec::new();
    match setting.kind {
        SettingType::Secret => {
            if let Value::String(typed) = value.take() {
                secrets.push((Entry::of_setting(plugin, &setting.key), typed));
            }
        }
        SettingType::List => {
            for item in value.as_array_mut().into_iter().flatten() {
                let Some(item) = item.as_object_mut() else {
                    continue;
                };
                let id = item.get("id").and_then(Value::as_str);
                let id = id.unwrap_or_default().to_owned();
                for field in &setting.fields {
                    if field.kind == SettingType::Secret
                        && let Some(Value::String(typed)) = item.remove(&field.key)
                    {
                        let entry = Entry::of_item(plugin, &setting.key, &id, &field.key);
                        secrets.push((entry, typed));
                    }
                }
            }
        }
        _ => {}
    }
    secrets
}

/// The marks of the items a script names, ticked at `since`.
pub fn ticked(value: &Value, since: i64) -> Value {
    let Some(items) = value.as_array() else {
        return value.clone();
    };
    let items = items.iter().filter_map(Value::as_str);
    let marks = items.map(|item| (item.to_owned(), json!({ "since": since })));
    Value::Object(marks.collect())
}
