//! JSON-RPC 2.0, as MCP uses it: no batches, and ids are whole numbers or
//! texts.

use serde_json::{Map, Value, json};

pub(crate) const PARSE_ERROR: i64 = -32700;
pub(crate) const INVALID_REQUEST: i64 = -32600;
pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const INVALID_PARAMS: i64 = -32602;
/// Of MCP: the headers of an HTTP request say something else than its body.
pub(crate) const HEADER_MISMATCH: i64 = -32020;
/// Of MCP: a revision of the protocol this server does not speak.
pub(crate) const UNSUPPORTED_VERSION: i64 = -32022;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Id {
    Number(i64),
    Text(String),
}

impl Id {
    pub fn read(value: &Value) -> Option<Self> {
        match value {
            Value::Number(number) => number.as_i64().map(Self::Number),
            Value::String(text) => Some(Self::Text(text.clone())),
            _ => None,
        }
    }

    fn value(&self) -> Value {
        match self {
            Self::Number(number) => json!(number),
            Self::Text(text) => json!(text),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Message {
    Request(Request),
    Notification {
        method: String,
        params: Value,
    },
    /// To a request of ours, and there are none.
    Answer,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Request {
    pub id: Id,
    pub method: String,
    /// Null when there are none.
    pub params: Value,
}

impl Request {
    /// The version of the protocol the request itself names.
    pub fn version(&self) -> Option<&str> {
        self.meta("io.modelcontextprotocol/protocolVersion")?
            .as_str()
    }

    /// What a request of 2026-07-28 or later has to say of itself, and does
    /// not.
    pub fn missing(&self) -> Vec<&'static str> {
        const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
        let mut missing = Vec::new();
        if self.version().is_none() {
            missing.push("io.modelcontextprotocol/protocolVersion");
        }
        if !self.meta(CAPABILITIES).is_some_and(Value::is_object) {
            missing.push(CAPABILITIES);
        }
        missing
    }

    fn meta(&self, key: &str) -> Option<&Value> {
        self.params.get("_meta")?.get(key)
    }
}

/// None for JSON that is no message.
pub(crate) fn read(mut value: Value) -> Option<Message> {
    let message = value.as_object_mut()?;
    if message.get("jsonrpc")? != "2.0" {
        return None;
    }
    let id = message.get("id").map(Id::read);
    match message.remove("method") {
        Some(Value::String(method)) => {
            let params = message.remove("params").unwrap_or_default();
            Some(match id {
                Some(id) => Message::Request(Request {
                    id: id?,
                    method,
                    params,
                }),
                None => Message::Notification { method, params },
            })
        }
        Some(_) => None,
        None if message.contains_key("result") => id?.map(|_| Message::Answer),
        None if message.get("error").is_some_and(Value::is_object) => Some(Message::Answer),
        None => None,
    }
}

/// A request that failed as JSON-RPC sees it. What a tool has to say about a
/// failure is a result.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Failure {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl Failure {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Also for a method that is known but not used as it should.
    pub fn no_method(method: &str) -> Self {
        Self::new(METHOD_NOT_FOUND, method)
    }

    /// The whole message; `id` is none when the request had none to read.
    pub fn message(&self, id: Option<&Id>) -> Value {
        let mut error = Map::new();
        error.insert("code".to_owned(), json!(self.code));
        error.insert("message".to_owned(), json!(self.message));
        if let Some(data) = &self.data {
            error.insert("data".to_owned(), data.clone());
        }
        let mut message = json!({ "jsonrpc": "2.0", "error": error });
        if let Some(id) = id {
            message["id"] = id.value();
        }
        message
    }
}

pub(crate) type Outcome = Result<Value, Failure>;

pub(crate) fn answer(id: &Id, outcome: &Outcome) -> Value {
    match outcome {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id.value(), "result": result }),
        Err(failure) => failure.message(Some(id)),
    }
}
