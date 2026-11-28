//! External tools: places the Forward dialog can send selected messages to.
//!
//! A tool is a webhook (an HTTP endpoint) or an Orca bot. A person picks one
//! by hand for each send; a webhook's answer may come back as a draft in the
//! message box, never as a sent message. Nothing here logs or reports the
//! target (a webhook URL carries its key), the text, a file path, or a body.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Deserializer, Serialize};

/// How long a tool may take to take the messages and answer.
const ANSWER_TIME: Duration = Duration::from_secs(300);
/// The longest answer kept, in bytes.
const MAX_ANSWER: usize = 64 * 1024;
/// How long one `orca` command may run.
const ORCA_TIME: Duration = Duration::from_secs(30);
/// The most of an `orca` command's output read, in bytes.
const ORCA_OUTPUT: u64 = 1024 * 1024;
/// The longest reason from Orca shown or logged, in bytes.
const ORCA_REASON: usize = 300;
/// How often the bot's chat is read while it answers.
const ANSWER_POLL: Duration = Duration::from_secs(2);
/// How long a new bot chat may stay unreadable after the send.
const CHAT_WAIT: Duration = Duration::from_secs(15);
/// The sender name ZapFast gives Orca. It runs in no Orca terminal, and
/// Orca refuses mail from outside one that names no sender
/// (`no_active_sender_terminal`). No Orca terminal has this handle.
const ORCA_SENDER: &str = "parlo";
/// The last lines of every message to a bot. Orca tells the bot to answer
/// with `orca orchestration reply`, which cannot reach [`ORCA_SENDER`]
/// (`terminal_not_found`): a bot that tries says so instead of answering.
const ORCA_ANSWER_HERE: &str = "\n\nAnswer here in this chat. Parlo reads your answer from this \
     chat and has no Orca mailbox, so do not use `orca orchestration reply`.";
/// The caller identity an Orca terminal hands down to what it starts. A
/// ZapFast started from one would pass it on to the CLI, which then speaks
/// for that terminal and refuses [`ORCA_SENDER`] (`consumer_fenced`), or,
/// with a paired server's address, sends away from the bot on this computer.
const ORCA_CALLER_ENV: [&str; 15] = [
    "ORCA_TERMINAL_HANDLE",
    "ORCA_PANE_KEY",
    "ORCA_SESSION_ID",
    "ORCA_RUN_ID",
    "ORCA_WORKTREE_ID",
    "ORCA_DISPATCH_ID",
    "ORCA_TASK_ID",
    "ORCA_AGENT_SESSION_ID",
    "ORCA_AGENT_SESSION_SPAWN_TOKEN",
    "ORCA_AGENT_SESSION_TOOL_TOKEN",
    "ORCA_BOT_TOOLS_TOKEN",
    "ORCA_MCP_TOKEN",
    "ORCA_STRUCTURED_SESSION",
    "ORCA_ENVIRONMENT",
    "ORCA_PAIRING_CODE",
];

/// What a tool is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolKind {
    /// An HTTP endpoint: a POST with the text, and the media as parts.
    #[default]
    Webhook,
    /// A bot of the Orca app on this computer, reached through its CLI.
    Orca,
}

impl ToolKind {
    pub const ALL: [ToolKind; 2] = [Self::Webhook, Self::Orca];

    pub fn label(self) -> &'static str {
        match self {
            Self::Webhook => "Webhook",
            Self::Orca => "Orca bot",
        }
    }
}

/// One tool from Settings.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tool {
    pub name: String,
    pub kind: ToolKind,
    /// Webhook: the URL. Orca: the bot's name.
    pub target: String,
    /// Whether a webhook's answer becomes a draft in the origin chat.
    pub answer: bool,
    /// How many automatic answers to contacts' mentions it may send in one
    /// chat in an hour (`docs/EXTERNAL-TOOLS.md`, "Mentions by contacts").
    pub auto_limit: u32,
    /// Put before each automatic answer, such as `🤖 Bot:`; empty for none.
    pub auto_prefix: String,
}

/// Automatic answers a tool sends in one chat in an hour unless Settings
/// says otherwise.
pub const AUTO_LIMIT: u32 = 10;

impl Default for Tool {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: ToolKind::Webhook,
            target: String::new(),
            answer: true,
            auto_limit: AUTO_LIMIT,
            auto_prefix: String::new(),
        }
    }
}

/// Leaves the target out: a webhook URL carries its key.
impl std::fmt::Debug for Tool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tool")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl Tool {
    /// Whether the Forward dialog offers it.
    pub fn usable(&self) -> bool {
        !self.name.trim().is_empty() && !self.target.trim().is_empty()
    }
}

/// Reads the Settings list, dropping an entry this build does not
/// understand rather than failing the whole settings file.
pub fn tolerant<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Tool>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let serde_json::Value::Array(entries) = value else {
        return Ok(Vec::new());
    };
    Ok(entries
        .into_iter()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .collect())
}

/// A downloaded media file sent with the text.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolFile {
    pub path: PathBuf,
    pub mime: String,
    /// The name the tool sees, such as `1.jpg`.
    pub name: String,
}

/// Sends the text and files to the tool, with the person's prompt when there
/// is one. `Ok(Some(text))` is its answer, `Ok(None)` a delivery without one,
/// `Err` a sentence for a toast.
pub fn send(
    tool: &Tool,
    text: &str,
    prompt: Option<&str>,
    files: &[ToolFile],
) -> Result<Option<String>, String> {
    match tool.kind {
        ToolKind::Webhook => send_webhook(tool, text, prompt, files),
        ToolKind::Orca => send_orca(tool, text, prompt, files),
    }
}

fn send_webhook(
    tool: &Tool,
    text: &str,
    prompt: Option<&str>,
    files: &[ToolFile],
) -> Result<Option<String>, String> {
    use reqwest::blocking::multipart::{Form, Part};
    let name = &tool.name;
    let refused = || "A webhook must use HTTPS, or HTTP on this computer".to_owned();
    let url = reqwest::Url::parse(tool.target.trim()).map_err(|_| refused())?;
    let local = is_loopback(&url);
    match url.scheme() {
        "https" => {}
        "http" if local => {}
        _ => return Err(refused()),
    }
    crate::proxy::https_ready();
    let mut builder = reqwest::blocking::Client::builder()
        .user_agent(concat!("ZapFast/", env!("CARGO_PKG_VERSION")))
        .timeout(ANSWER_TIME)
        .redirect(reqwest::redirect::Policy::none());
    if local {
        builder = builder.no_proxy();
    } else if let Some(proxy) = crate::proxy::reqwest_proxy() {
        builder = builder.proxy(proxy);
    }
    let unreachable = || format!("{name} could not be reached");
    let client = builder.build().map_err(|_| unreachable())?;
    let request = client.post(url);
    let request = if files.is_empty() {
        // Without a prompt the body is exactly what it was before prompts.
        let mut body = serde_json::json!({ "text": text });
        if let Some(prompt) = prompt {
            body["prompt"] = prompt.into();
        }
        request
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
    } else {
        let mut form = Form::new().text("text", text.to_owned());
        if let Some(prompt) = prompt {
            form = form.text("prompt", prompt.to_owned());
        }
        for file in files {
            let bytes = std::fs::read(&file.path)
                .map_err(|_| format!("Could not read the media for {name}"))?;
            let mime = if Part::bytes(Vec::new()).mime_str(&file.mime).is_ok() {
                file.mime.as_str()
            } else {
                "application/octet-stream"
            };
            let part = Part::bytes(bytes)
                .file_name(file.name.clone())
                .mime_str(mime)
                .map_err(|_| format!("Could not read the media for {name}"))?;
            form = form.part("file", part);
        }
        request.multipart(form)
    };
    let response = request.send().map_err(|_| unreachable())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{name} answered with HTTP {}", status.as_u16()));
    }
    if !tool.answer {
        return Ok(None);
    }
    let json = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("json"));
    let mut body = Vec::new();
    response
        .take(MAX_ANSWER as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|_| format!("{name}'s answer could not be read"))?;
    if body.len() > MAX_ANSWER {
        return Err(format!("{name}'s answer is too long"));
    }
    let answer = if json {
        serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|value| value.get("text")?.as_str().map(str::to_owned))
            .unwrap_or_default()
    } else {
        String::from_utf8_lossy(&body).into_owned()
    };
    let answer = answer.trim();
    Ok((!answer.is_empty()).then(|| answer.to_owned()))
}

/// Whether the URL names this computer.
fn is_loopback(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Hands the messages to an Orca bot as a job in a new chat of its own, and
/// with **Answer** on reads the bot's answer back from that chat. ZapFast runs
/// outside any Orca terminal, so it names itself as the sender
/// ([`ORCA_SENDER`]); Orca has no mailbox for that name, so the answer is read
/// from the chat (`orca agent read`), never from mail. Media goes as paths on
/// this computer, which the bot can open.
fn send_orca(
    tool: &Tool,
    text: &str,
    prompt: Option<&str>,
    files: &[ToolFile],
) -> Result<Option<String>, String> {
    let bot = tool.target.trim();
    if bot.is_empty()
        || !bot
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("An Orca bot name has only letters, digits, - and _".to_owned());
    }
    let name = &tool.name;
    let failed = |step: &str, failure: OrcaFailure| {
        log::warn!("Orca tool {name}: {step} failed: {failure:?}");
        failure.sentence(name)
    };
    let unwritten = || format!("The message for {name} could not be written");
    let mut body = tempfile::Builder::new()
        .prefix("zapfast-tool-")
        .suffix(".txt")
        .tempfile()
        .map_err(|_| unwritten())?;
    let message = orca_body(text, prompt, files) + ORCA_ANSWER_HERE;
    std::io::Write::write_all(&mut body, message.as_bytes()).map_err(|_| unwritten())?;
    let to = format!("bot:{bot}");
    let sent = orca(
        &[
            "orchestration".as_ref(),
            "send".as_ref(),
            "--from".as_ref(),
            ORCA_SENDER.as_ref(),
            "--to".as_ref(),
            to.as_ref(),
            "--type".as_ref(),
            "handoff".as_ref(),
            "--chat".as_ref(),
            "new".as_ref(),
            "--subject".as_ref(),
            "From ZapFast".as_ref(),
            "--body-file".as_ref(),
            body.path().as_os_str(),
            "--full".as_ref(),
            "--json".as_ref(),
        ],
        ORCA_TIME,
    )
    .map_err(|failure| failed("send", failure))?;
    if !tool.answer {
        return Ok(None);
    }
    let in_orca = "Its answer is in Orca.";
    let chat = sent
        .pointer("/result/message/to_handle")
        .and_then(serde_json::Value::as_str)
        .filter(|chat| chat.starts_with("orca_session_id:"))
        .ok_or_else(|| {
            log::warn!("Orca tool {name}: send named no chat");
            format!("Orca did not say which chat {name} answers in. {in_orca}")
        })?
        .to_owned();
    let start = Instant::now();
    let deadline = start + ANSWER_TIME;
    let mut previous = None;
    loop {
        match orca(
            &[
                "agent".as_ref(),
                "read".as_ref(),
                chat.as_ref(),
                "--limit".as_ref(),
                "100".as_ref(),
                "--json".as_ref(),
            ],
            ORCA_TIME,
        ) {
            Ok(read) => {
                let answer = orca_answer(&read);
                // No state means unknown, never done: an answer that stopped
                // changing between two reads is taken then.
                let done = match read.pointer("/result/state").and_then(|s| s.as_str()) {
                    Some(state) => state == "done",
                    None => answer.is_some() && answer == previous,
                };
                if done && answer.is_some() {
                    return Ok(answer);
                }
                previous = answer;
            }
            // The new chat may take a moment to be readable.
            Err(_) if start.elapsed() < CHAT_WAIT => {}
            Err(failure) => return Err(failed("read", failure)),
        }
        if Instant::now() + ANSWER_POLL >= deadline {
            break;
        }
        std::thread::sleep(ANSWER_POLL);
    }
    Err(format!("{name} did not answer in time. {in_orca}"))
}

/// The bot's answer in an `orca agent read` of its chat: what it said after
/// the newest message to it, cut to [`MAX_ANSWER`]. When that message has left
/// the read's window, everything the bot said in it.
fn orca_answer(read: &serde_json::Value) -> Option<String> {
    let entries = read.pointer("/result/entries")?.as_array()?;
    let said = |entry: &serde_json::Value, role: &str| {
        entry.get("kind").and_then(|k| k.as_str()) == Some("message")
            && entry.get("role").and_then(|r| r.as_str()) == Some(role)
    };
    let after = entries
        .iter()
        .rposition(|entry| said(entry, "user"))
        .map_or(0, |asked| asked + 1);
    let answer = entries[after..]
        .iter()
        .filter(|entry| said(entry, "assistant"))
        .filter_map(|entry| entry.get("text")?.as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut end = answer.len().min(MAX_ANSWER);
    while !answer.is_char_boundary(end) {
        end -= 1;
    }
    let answer = answer[..end].trim();
    (!answer.is_empty()).then(|| answer.to_owned())
}

/// The message an Orca bot reads: the person's prompt when there is one, the
/// messages, then where the media is. Without a prompt it is the messages
/// alone, as before prompts.
fn orca_body(text: &str, prompt: Option<&str>, files: &[ToolFile]) -> String {
    let mut body = match prompt {
        // A query by mention carries no messages, only the prompt.
        Some(prompt) if text.is_empty() => format!("Prompt:\n{prompt}"),
        Some(prompt) => format!("Prompt:\n{prompt}\n\nForwarded messages:\n{text}"),
        None => text.to_owned(),
    };
    if !files.is_empty() {
        body.push_str("\n\nFiles on this computer:\n");
        for file in files {
            body.push_str(&format!("- {}\n", file.path.display()));
        }
    }
    body
}

/// The Orca CLI, as Orca's own guide resolves it. On Linux a bare `orca` is
/// usually the GNOME screen reader.
fn orca_program() -> OsString {
    if let Some(command) = std::env::var_os("ORCA_CLI_COMMAND").filter(|c| !c.is_empty()) {
        return command;
    }
    if cfg!(target_os = "linux") {
        "orca-ide".into()
    } else {
        "orca".into()
    }
}

/// Why an `orca` command did not succeed.
#[derive(Debug, PartialEq)]
enum OrcaFailure {
    /// The CLI could not start.
    Missing,
    /// It ran past its time and was stopped.
    TimedOut,
    /// It ended without `"ok": true`: Orca's reason (its error code, then its
    /// message, such as `no_active_sender_terminal: …`) when it gave one.
    Refused(Option<String>),
}

impl OrcaFailure {
    /// The sentence for a toast.
    fn sentence(&self, name: &str) -> String {
        match self {
            Self::Missing => "Orca was not found on this computer".to_owned(),
            Self::TimedOut => format!("Orca did not respond in time for {name}"),
            Self::Refused(Some(reason)) => format!("Orca refused the message for {name}: {reason}"),
            Self::Refused(None) => format!("Orca refused the message for {name}"),
        }
    }
}

/// Runs the Orca CLI for at most `time`: its JSON when it reports
/// `"ok": true`, else why not.
fn orca(args: &[&OsStr], time: Duration) -> Result<serde_json::Value, OrcaFailure> {
    let mut command = Command::new(orca_program());
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in ORCA_CALLER_ENV {
        command.env_remove(name);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|_| OrcaFailure::Missing)?;
    fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe.take(ORCA_OUTPUT).read_to_end(&mut out);
            }
            out
        })
    }
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + time;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = stdout.join().unwrap_or_default();
    let err = stderr.join().unwrap_or_default();
    let Some(status) = status else {
        return Err(OrcaFailure::TimedOut);
    };
    match reported_ok(&out) {
        Some(value) if status.success() => Ok(value),
        _ => Err(OrcaFailure::Refused(orca_reason(&out, &err))),
    }
}

/// The CLI's JSON when it says `"ok": true`.
fn reported_ok(out: &[u8]) -> Option<serde_json::Value> {
    serde_json::from_slice::<serde_json::Value>(out)
        .ok()
        .filter(|value| value.get("ok") == Some(&serde_json::Value::Bool(true)))
}

/// Why the CLI failed, in its own words: `code: message` from the `error` of
/// its JSON, else the last line it wrote to stderr, on one line and cut to
/// [`ORCA_REASON`] bytes. Orca's reasons name commands and handles, never the
/// message sent.
fn orca_reason(out: &[u8], err: &[u8]) -> Option<String> {
    let json = serde_json::from_slice::<serde_json::Value>(out)
        .ok()
        .and_then(|value| {
            let error = value.get("error")?;
            let code = error.get("code").and_then(|c| c.as_str());
            let message = error.get("message").and_then(|m| m.as_str());
            match (code, message) {
                (Some(code), Some(message)) => Some(format!("{code}: {message}")),
                (Some(text), None) | (None, Some(text)) => Some(text.to_owned()),
                (None, None) => None,
            }
        });
    let reason = json.or_else(|| {
        String::from_utf8_lossy(err)
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty() && !line.starts_with('{'))
            .map(|line| line.trim_start_matches("error:").trim().to_owned())
    })?;
    let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut end = reason.len().min(ORCA_REASON);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    let reason = reason[..end].trim();
    (!reason.is_empty()).then(|| reason.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    /// Serves one request and hands back what arrived.
    fn serve(
        status: &str,
        content_type: &str,
        body: &str,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook?key=secret", listener.local_addr().unwrap());
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let read = stream.read(&mut buffer).unwrap();
                request.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&request);
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .lines()
                        .find_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            key.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
                if read == 0 {
                    break;
                }
            }
            stream.write_all(response.as_bytes()).unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (url, handle)
    }

    fn webhook(url: &str) -> Tool {
        Tool {
            name: "Echo".into(),
            kind: ToolKind::Webhook,
            target: url.into(),
            answer: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_webhook_gets_json_and_its_text_field_becomes_the_answer() {
        let (url, server) = serve("200 OK", "application/json", r#"{"text":" pong "}"#);
        let answer = send(&webhook(&url), "hi", None, &[]);
        let request = server.join().unwrap();
        assert_eq!(answer, Ok(Some("pong".to_owned())));
        assert!(
            request
                .to_lowercase()
                .contains("content-type: application/json")
        );
        // Without a prompt, exactly the body sent before prompts existed.
        assert!(request.ends_with(r#"{"text":"hi"}"#));
    }

    #[test]
    fn a_prompt_goes_in_its_own_json_field() {
        let (url, server) = serve("200 OK", "text/plain", "");
        assert_eq!(
            send(&webhook(&url), "hi", Some("Summarize this"), &[]),
            Ok(None)
        );
        let request = server.join().unwrap();
        let body = &request[request.find("\r\n\r\n").unwrap() + 4..];
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({ "text": "hi", "prompt": "Summarize this" })
        );
    }

    #[test]
    fn media_goes_as_multipart_parts_with_the_prompt_only_when_given() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"jpeg bytes").unwrap();
        let files = [ToolFile {
            path: file.path().to_owned(),
            mime: "image/jpeg".into(),
            name: "1.jpg".into(),
        }];
        for prompt in [Some("Transcribe it"), None] {
            let (url, server) = serve("200 OK", "text/plain", "");
            assert_eq!(send(&webhook(&url), "hi", prompt, &files), Ok(None));
            let request = server.join().unwrap();
            assert!(request.contains("name=\"text\"\r\n\r\nhi\r\n"));
            assert!(request.contains(r#"name="file"; filename="1.jpg""#));
            assert!(request.contains("image/jpeg"));
            assert!(request.contains("jpeg bytes"));
            assert_eq!(
                request.contains("name=\"prompt\"\r\n\r\nTranscribe it\r\n"),
                prompt.is_some()
            );
            assert_eq!(request.contains("name=\"prompt\""), prompt.is_some());
        }
    }

    #[test]
    fn an_answer_without_text_is_none() {
        let (url, server) = serve("200 OK", "application/json", r#"{"ok":true}"#);
        assert_eq!(send(&webhook(&url), "hi", None, &[]), Ok(None));
        server.join().unwrap();
        let (url, server) = serve("200 OK", "text/plain", "  ");
        assert_eq!(send(&webhook(&url), "hi", None, &[]), Ok(None));
        server.join().unwrap();
        let (url, server) = serve("200 OK", "text/plain", "pong");
        assert_eq!(
            send(&webhook(&url), "hi", None, &[]),
            Ok(Some("pong".to_owned()))
        );
        server.join().unwrap();
    }

    #[test]
    fn answer_off_ignores_the_body() {
        let (url, server) = serve("200 OK", "text/plain", "pong");
        let tool = Tool {
            answer: false,
            ..webhook(&url)
        };
        assert_eq!(send(&tool, "hi", None, &[]), Ok(None));
        server.join().unwrap();
    }

    #[test]
    fn an_http_error_names_only_the_status() {
        let (url, server) = serve("500 Internal Server Error", "text/plain", "secret detail");
        let error = send(&webhook(&url), "hi", None, &[]).unwrap_err();
        server.join().unwrap();
        assert_eq!(error, "Echo answered with HTTP 500");
    }

    #[test]
    fn plain_http_off_this_computer_is_refused() {
        let error = send(&webhook("http://example.com/hook"), "hi", None, &[]).unwrap_err();
        assert_eq!(error, "A webhook must use HTTPS, or HTTP on this computer");
        assert!(send(&webhook("ftp://localhost/"), "hi", None, &[]).is_err());
    }

    #[test]
    fn debug_hides_the_target() {
        let shown = format!("{:?}", webhook("https://example.com/hook?key=secret"));
        assert!(shown.contains("Echo"));
        assert!(!shown.contains("secret"));
    }

    /// Asks a real Orca bot, named by `ZAPFAST_ORCA_BOT`, through the Orca
    /// CLI on this computer, and expects its answer back.
    #[test]
    #[ignore = "asks a real Orca bot; set ZAPFAST_ORCA_BOT"]
    fn a_real_orca_bot_answers() {
        let Some(bot) = std::env::var("ZAPFAST_ORCA_BOT").ok() else {
            return;
        };
        let tool = Tool {
            name: "Orca".into(),
            kind: ToolKind::Orca,
            target: bot,
            answer: true,
            ..Default::default()
        };
        let answer = send(&tool, "Reply with the single word pong", None, &[]);
        // The answer itself, not a note that a reply could not be mailed.
        assert!(
            answer
                .as_ref()
                .is_ok_and(|answer| answer.as_deref().is_some_and(|a| a
                    .trim_matches(|c: char| !c.is_alphanumeric())
                    .eq_ignore_ascii_case("pong"))),
            "{answer:?}"
        );
    }

    #[test]
    fn an_orca_bot_name_cannot_carry_arguments() {
        let tool = Tool {
            kind: ToolKind::Orca,
            target: "bot --to other".into(),
            ..webhook("")
        };
        assert_eq!(
            send(&tool, "hi", None, &[]),
            Err("An Orca bot name has only letters, digits, - and _".to_owned())
        );
    }

    #[test]
    fn an_orca_body_lists_the_media_paths() {
        let files = [ToolFile {
            path: PathBuf::from("media").join("a.jpg"),
            mime: "image/jpeg".into(),
            name: "1.jpg".into(),
        }];
        let body = orca_body("hi", None, &files);
        assert!(body.starts_with("hi\n\nFiles on this computer:\n- "));
        assert!(body.ends_with("a.jpg\n"));
        assert_eq!(orca_body("hi", None, &[]), "hi");
    }

    #[test]
    fn an_orca_body_puts_the_prompt_before_the_messages() {
        assert_eq!(
            orca_body("[10:00] Ada: hi", Some("Open a ticket"), &[]),
            "Prompt:\nOpen a ticket\n\nForwarded messages:\n[10:00] Ada: hi"
        );
        // A query by mention: the prompt alone.
        assert_eq!(
            orca_body("", Some("Open a ticket"), &[]),
            "Prompt:\nOpen a ticket"
        );
    }

    #[test]
    fn a_mention_query_sends_an_empty_text_and_the_prompt() {
        let (url, server) = serve("200 OK", "application/json", r#"{"text":"ok"}"#);
        assert_eq!(
            send(&webhook(&url), "", Some("melhore isto"), &[]),
            Ok(Some("ok".to_owned()))
        );
        let request = server.join().unwrap();
        let body = &request[request.find("\r\n\r\n").unwrap() + 4..];
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({ "text": "", "prompt": "melhore isto" })
        );
    }

    #[test]
    fn orca_success_needs_ok_true() {
        assert!(reported_ok(br#"{"ok":true,"result":{}}"#).is_some());
        assert!(reported_ok(br#"{"ok":false}"#).is_none());
        assert!(reported_ok(b"not json").is_none());
    }

    #[test]
    fn the_orca_answer_is_what_the_bot_said_after_the_message() {
        // Shaped like `orca agent read orca_session_id:<chat> --json`.
        let read = serde_json::json!({"ok": true, "result": {"state": "done", "entries": [
            {"kind": "message", "role": "user", "text": "From: PARLO (parlo) (handoff) hi"},
            {"kind": "tool", "role": "assistant", "text": "ran a tool"},
            {"kind": "message", "role": "assistant", "text": " Looking. "},
            {"kind": "message", "role": "assistant", "text": "pong"},
        ]}});
        assert_eq!(orca_answer(&read), Some("Looking.\n\npong".to_owned()));
        let waiting = serde_json::json!({"ok": true, "result": {"state": "working", "entries": [
            {"kind": "message", "role": "user", "text": "hi"},
        ]}});
        assert_eq!(orca_answer(&waiting), None);
        // The message has left the read's window: all the bot said counts.
        let past = serde_json::json!({"ok": true, "result": {"entries": [
            {"kind": "message", "role": "assistant", "text": "pong"},
        ]}});
        assert_eq!(orca_answer(&past), Some("pong".to_owned()));
        let long = serde_json::json!({"ok": true, "result": {"entries": [
            {"kind": "message", "role": "assistant", "text": "é".repeat(MAX_ANSWER)},
        ]}});
        assert!(orca_answer(&long).unwrap().len() <= MAX_ANSWER);
    }

    #[test]
    fn orca_failures_carry_orcas_own_reason() {
        // What Orca 1.4.282 prints for a send from outside an Orca terminal.
        let out = br#"{"ok":false,"error":{"code":"no_active_sender_terminal","message":"Could not determine the calling terminal."}}"#;
        let err = b"error: no_active_sender_terminal: Could not determine the calling terminal.\n";
        let reason = orca_reason(out, err);
        assert_eq!(
            reason.as_deref(),
            Some("no_active_sender_terminal: Could not determine the calling terminal.")
        );
        assert_eq!(
            OrcaFailure::Refused(reason).sentence("BabyShark"),
            "Orca refused the message for BabyShark: no_active_sender_terminal: \
             Could not determine the calling terminal."
        );
        // Without JSON, the last line of stderr, keep-alive lines aside.
        assert_eq!(
            orca_reason(
                b"",
                b"error: runtime_timeout:  Timed out\n{\"_keepalive\":1}\n"
            )
            .as_deref(),
            Some("runtime_timeout: Timed out")
        );
        assert_eq!(orca_reason(b"", b""), None);
        assert_eq!(
            OrcaFailure::Refused(None).sentence("BabyShark"),
            "Orca refused the message for BabyShark"
        );
        let long = format!(
            "{{\"ok\":false,\"error\":{{\"code\":\"{}\"}}}}",
            "é".repeat(400)
        );
        assert!(orca_reason(long.as_bytes(), b"").unwrap().len() <= ORCA_REASON);
    }

    #[test]
    fn an_unknown_tool_is_dropped_and_the_rest_kept() {
        #[derive(Deserialize)]
        struct Holder {
            #[serde(deserialize_with = "tolerant")]
            tools: Vec<Tool>,
        }
        let holder: Holder = serde_json::from_str(
            r#"{"tools":[{"name":"A","kind":"carrier-pigeon","target":"x"},{"name":"B","kind":"orca","target":"bot"}]}"#,
        )
        .unwrap();
        assert_eq!(holder.tools.len(), 1);
        assert_eq!(holder.tools[0].name, "B");
        let holder: Holder = serde_json::from_str(r#"{"tools":"nonsense"}"#).unwrap();
        assert!(holder.tools.is_empty());
    }
}
