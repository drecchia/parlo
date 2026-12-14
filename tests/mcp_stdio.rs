//! `zapfast --mcp` as a real process: standard output carries only protocol
//! messages, and closing standard input stops it. The profile folders are
//! empty and temporary, so no account exists and nothing connects to WhatsApp.
//!
//! Unix only: on Windows the profile folders come from the system's known
//! folders, which these variables do not move, so the test would run against
//! the machine's real profile and its linked account.
#![cfg(unix)]

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn stdout_carries_only_protocol_messages_and_closing_stdin_stops_the_server() {
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_zapfast"));
    command
        .arg("--mcp")
        .arg("--verbose")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_RUNTIME_DIR", home.path().join("run"))
        .env("APPDATA", home.path().join("appdata"))
        .env("LOCALAPPDATA", home.path().join("localappdata"))
        // The log check relies on the `--verbose` filter, which an inherited
        // RUST_LOG would replace (nixpkgs sets it empty: errors only).
        .env_remove("RUST_LOG")
        .env_remove("ZAPFAST_MCP_ALLOW_WRITE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let environment = child_environment(&command);
    let mut child = command.spawn().expect("zapfast starts");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut stderr = child.stderr.take().unwrap();
    // Every byte, so a failure can show what arrived; bytes read before an
    // error are kept.
    let logs = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let error = stderr.read_to_end(&mut bytes).err();
        (bytes, error)
    });

    let mut read = move || {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        assert!(!line.is_empty(), "the server closed its output early");
        let message: serde_json::Value = serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("stdout held a non-protocol line ({error}): {line}"));
        assert_eq!(message["jsonrpc"], "2.0", "{line}");
        message
    };
    let mut send = |message: serde_json::Value| {
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    };

    send(serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                   "clientInfo": {"name": "test", "version": "0"}}
    }));
    assert_eq!(read()["result"]["serverInfo"]["name"], "zapfast-mcp");
    send(serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    send(serde_json::json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "whatsapp_list_chats", "arguments": {}}
    }));
    let answer = read();
    assert_eq!(answer["result"]["isError"], true);
    assert_eq!(
        answer["result"]["structuredContent"]["error_code"],
        "not_linked"
    );

    // Closing standard input is how a client says it is done.
    drop(stdin);
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "the server kept running after its input closed"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status:?}");
    // The verbose log went to standard error, not into the protocol. One line
    // of detail on failure, so it survives a CI log cut to its last lines.
    let (logs, read_error) = logs.join().unwrap();
    assert!(
        read_error.is_none() && std::str::from_utf8(&logs).is_ok_and(|text| !text.is_empty()),
        "standard error held no readable log: exit {status:?}, {} bytes, read error {read_error:?}, \
         environment [{environment}], text {:?}",
        logs.len(),
        String::from_utf8_lossy(&logs),
    );
}

/// The variables that place the child's files and shape its log, as the
/// child sees them: set by the test, else inherited.
fn child_environment(command: &Command) -> String {
    [
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_RUNTIME_DIR",
        "RUST_LOG",
        "NO_COLOR",
        "TERM",
    ]
    .iter()
    .map(|name| {
        let value = command
            .get_envs()
            .find(|(key, _)| *key == OsStr::new(name))
            .map_or_else(
                || std::env::var_os(name),
                |(_, value)| value.map(OsStr::to_os_string),
            );
        format!("{name}={value:?}")
    })
    .collect::<Vec<_>>()
    .join(" ")
}
