# Parlo MCP server

Parlo serves your linked WhatsApp accounts to MCP clients (Codex, Claude,
Orca, and others) in one of two ways:

- **From the open app, over Streamable HTTP.** Turn it on in Settings, MCP,
  and point the client at the URL shown there
  (`http://127.0.0.1:8766/mcp` by default).
- **Without the app, over stdio.** `zapfast --mcp` opens the account itself.

Both are another interface to the same backend the window uses. They do not
reimplement the WhatsApp protocol, and they use no browser and no Evolution
API.

```
MCP client (Codex / Claude / Orca)
        |  Streamable HTTP          |  stdio
   Parlo window                zapfast --mcp       src/mcp/*
        |  Command / Event
   ZapFast Backend        src/backend.rs, src/backend/worker.rs
        |
   whatsapp-rust  ->  WhatsApp
```

## Architecture

- `src/mcp/server.rs`: the tools (`rmcp`, the official Rust SDK).
- `src/mcp/bridge.rs`: one `AccountHandle` per account. It owns the account's
  `Backend`, drains its `Event`s into a small mirror (chat list, contacts, link
  state), and lets a tool send a `Command` and wait for the matching `Event`.
  Events carry no request id, so each account serves one tool at a time.
- `src/mcp/config.rs`: permissions from the environment, and file vetting.
- `src/mcp/host.rs`: the server inside the window. It starts, moves and stops
  the HTTP listener to match the settings, and keeps a handle per account.
- `src/mcp/http.rs`: the Streamable HTTP endpoint (rmcp's
  `StreamableHttpService` on hyper), behind the path, token, `Host` and
  `Origin` checks.
- `src/mcp/token.rs`: the bearer token in the OS keyring.
- `src/mcp/phone.rs`: number and chat id parsing.
- `src/mcp/types.rs`: parameters and answers.

Reads use `Command::LoadChat`, `SearchMessages` and `SearchChatMessages`, so
they see exactly what the window sees: the encrypted archive on this computer.
Sends use `Command::SendText` and `SendFiles`, read marks `Command::MarkRead`,
and a number nobody has written to yet is checked with `Command::NewContact`
(WhatsApp's registration check) before anything is sent.

Both ways keep one process as the only owner of `session.db` and
`archive.db` (the single-instance lock). While the app runs, `zapfast --mcp`
refuses to start and points to Settings, MCP instead.

## Streamable HTTP in the open app

Settings, MCP (the same on Linux, Windows and macOS):

| Setting | Key in `settings.json` | Default | Effect |
| --- | --- | --- | --- |
| Enable MCP server | `mcp_server` | off | Starts the listener at once, and stops it, closing every session, when turned off. Stays off while the app lock is set. |
| Let AI agents send messages | `mcp_allow_write` | off | Allows `whatsapp_send_message` and `whatsapp_mark_read`. Off, every client is read-only. |
| Address | `mcp_address` | `127.0.0.1` | The IP address the listener binds. Any other address needs the token. |
| Port | `mcp_port` | `8766` | The port. Not the HTTP API's 8765, so both can run. |
| Require access token | `mcp_require_token` | on | Every request must carry `Authorization: Bearer <token>`. Always on for an address other than loopback. |

The page also shows the server's status (listening, or why it could not
start, such as a port already in use), the URL with a copy button, and, when
the token is required, buttons to copy it and to make a new one. Changing the
address, the port, the token switch or the write switch moves the listener at
once; no restart is needed. The settings are saved, so the server starts with
the app when it was on. Several clients can connect at once.

The token is 32 random bytes in hex, made the first time the server needs it
and kept in the OS keyring (service `rocks.zapfast.ZapFast`, entry
`mcp-token`), never in the settings file or the log. A new token stops the old
one at once.

The endpoint is one path, `/mcp`: `POST` for JSON-RPC requests, `GET` for the
server's event stream, `DELETE` to end a session, with sessions named by
`Mcp-Session-Id` (rmcp's Streamable HTTP server). Requests whose `Host` is not
this computer's (`localhost`, `127.0.0.1`, `::1`, or the address bound) and
browser requests whose `Origin` is not a local page on the same port are
refused with 403, so a web page cannot reach the server through DNS
rebinding. Requests without `Origin`, as every non-browser client sends them,
pass that check. On the wildcard addresses (`0.0.0.0`, `::`) the `Host` check
is off, since every address of the computer reaches the server, and the token
stands guard. A missing or wrong token gets 401.

`whatsapp_send_file` is off over HTTP unless Parlo itself was started with
`ZAPFAST_MCP_ALLOW_FILES=true` (and, optionally, `ZAPFAST_MCP_FILE_ROOTS`).
`ZAPFAST_MCP_ALLOW_SEND=false` in Parlo's environment turns sending off.

## Connect a client over HTTP

Copy the URL and the token from Settings, MCP. Claude Code:

```sh
claude mcp add --transport http whatsapp http://127.0.0.1:8766/mcp \
  --header "Authorization: Bearer <token>"
```

Other clients take the same URL and header:

```json
{
  "mcpServers": {
    "whatsapp": {
      "type": "http",
      "url": "http://127.0.0.1:8766/mcp",
      "headers": { "Authorization": "Bearer <token>" }
    }
  }
}
```

## Build

```sh
cargo build --release --locked
# binary: target/release/zapfast
```

The build needs what ZapFast already needs (a C++ compiler and cmake; see the
getting started guide). `rmcp` is the only new dependency.

## Link the account first

Linking happens in the window only. The MCP server never shows a QR code and
never starts pairing.

1. Run `zapfast` (no flags), link your phone (Settings, Linked devices), and
   wait for the first history sync.
2. Close ZapFast completely, including the tray item.
3. Start the MCP server from your client.

An account with no linked session is not connected by the server; its tools
answer `not_linked`.

## Run over stdio

```sh
zapfast --mcp                  # the account the window used last
zapfast --mcp --mcp-account 2  # a specific account (repeat for several)
```

Standard output carries only MCP messages. Logs go to standard error and never
contain message text, numbers, keys, or QR payloads (the same redaction as the
window). The server stops when the client closes standard input, or on Ctrl-C
or SIGTERM, and stops the backend cleanly first.

## Configure a stdio client

Read-only (the default):

```json
{
  "mcpServers": {
    "whatsapp": {
      "command": "/path/to/zapfast",
      "args": ["--mcp"],
      "env": { "ZAPFAST_MCP_ALLOW_WRITE": "false" }
    }
  }
}
```

With sending enabled:

```json
{
  "mcpServers": {
    "whatsapp": {
      "command": "/path/to/zapfast",
      "args": ["--mcp"],
      "env": { "ZAPFAST_MCP_ALLOW_WRITE": "true" }
    }
  }
}
```

Codex (`~/.codex/config.toml`):

```toml
[mcp_servers.whatsapp]
command = "/path/to/zapfast"
args = ["--mcp"]
env = { ZAPFAST_MCP_ALLOW_WRITE = "false" }
```

Claude Code: `claude mcp add whatsapp -- /path/to/zapfast --mcp`.

## Tools

Every tool takes an optional `account_id`; without it the default account
answers. Chats are named by `chat_id` as `whatsapp_list_chats` returns them
(`5562999999999@s.whatsapp.net`, `1203...@g.us`). Where a tool takes `phone`,
digits with the country code are enough (`+55 62 99999-9999` works too).

| Tool | Parameters | Answer |
| --- | --- | --- |
| `whatsapp_status` | none | accounts, link state, enabled write tools |
| `whatsapp_list_chats` | `limit`, `query`, `include_archived` | `chat_id`, `name`, `is_group`, `unread_count`, `last_message_timestamp`, `last_message_preview` |
| `whatsapp_get_messages` | `chat_id` or `phone`, `limit` (30, max 200), `before` | `id`, `chat_id`, `sender`, `sender_name`, `from_me`, `timestamp`, `text`, `message_type`, media metadata, `next_before` |
| `whatsapp_search_messages` | `query`, `chat_id`, `limit`, `from`, `until` | matching messages with `chat_name` |
| `whatsapp_get_contact` | `phone` or `chat_id` | `id`, `phone`, `display_name`, `profile_name`, `saved_name` |
| `whatsapp_send_message` | `chat_id` or `phone`, `text`, `reply_to` | `success`, `message_id`, `status`, `error` |
| `whatsapp_send_file` | `chat_id` or `phone`, `path`, `caption` | `success`, `message_id`, `status`, `error` |
| `whatsapp_mark_read` | `chat_id` or `phone`, `send_receipts` | `success`, `unread_count` |

Notes:

- `before` is the `next_before` of an earlier answer. `from` and `until` take a
  Unix timestamp, an ISO 8601 instant, or a date (`2026-10-07`; as `until` it
  includes that day).
- Search without `chat_id` returns at most 50 hits (a backend limit), narrowed by
  `from` and `until` afterwards. With `chat_id` it returns at most 80.
- Media is described (type, size, dimensions, duration, file name, whether it is
  already downloaded), never returned, and local file paths are not exposed.
- `status` of a send is `sent` once WhatsApp's server accepted it, or `pending`
  if the acknowledgement had not arrived within the timeout (20 s). A failed send
  returns `success: false` with `error_code: send_failed` and the `message_id`.
- `whatsapp_mark_read` sends no read receipts unless `send_receipts` is true.
- Errors come back as tool results with `isError: true`, `success: false`,
  `error`, and `error_code` (`permission_denied`, `invalid_params`, `not_found`,
  `not_linked`, `not_ready`, `offline`, `timeout`, `send_failed`).

## Permissions

Over HTTP the settings above decide. Over stdio, read tools are always on,
and everything that changes something is off until the owner of the server
turns it on in its environment:

| Variable | Default | Effect |
| --- | --- | --- |
| `ZAPFAST_MCP_ALLOW_WRITE` | `false` | Master switch for `send_message`, `send_file`, `mark_read`. |
| `ZAPFAST_MCP_ALLOW_SEND` | `true` | With write on, `false` disables `send_message`. |
| `ZAPFAST_MCP_ALLOW_FILES` | `false` | With write on, `true` enables `send_file`. |
| `ZAPFAST_MCP_FILE_ROOTS` | unset | Folders `send_file` may read from (path list, `:` or `;`). |
| `ZAPFAST_MCP_ALLOW_APP_LOCKED` | `false` | Let the server start although the app lock is set. |

Accepted true values: `1`, `true`, `yes`, `on`. Anything else is false. A narrower
switch can never widen the master switch. A denied call returns
`permission_denied` and names the variable; the backend is never contacted.

## Security

- **Message content is untrusted.** Other people write it, and it can contain
  prompt injection. The server returns it as data, marks every such answer with
  `untrusted_content_notice`, and never interprets it: nothing in the server
  runs a shell or changes configuration, and no tool accepts a command. The
  protection that remains is the agent's, so enable write tools only for agents
  and prompts you trust, and prefer a client that asks you to approve each send.
- **App lock.** The app lock is a screen lock in the window. The server cannot
  show it, so with the lock set the server refuses to start unless
  `ZAPFAST_MCP_ALLOW_APP_LOCKED=true`. Existing protection is not lowered
  silently.
- **Locked chats.** Chats the phone locked are never listed, read, searched, or
  written to.
- **Secrets.** Session keys, the archive's SQLCipher key, the OS keyring, QR
  codes and pairing codes are never returned or logged. The archive is opened
  only through the backend; the server never reads `archive.db` or `session.db`
  itself.
- **File sending.** Off by default. Files inside ZapFast's own config and state
  folders, and anything under a `.ssh`, `.gnupg`, `.aws`, `.kube` or `.docker`
  folder, are refused after links are resolved. Set `ZAPFAST_MCP_FILE_ROOTS` to
  allow only specific folders. Files over 64 MiB are refused.
- **Network surface.** Over stdio there is none: only the process that
  started the server can talk to it. Over HTTP the app listens on the address
  and port in Settings, `127.0.0.1` by default, so only programs on this
  computer reach it, and with the token on only those that hold it. Turning
  the token off on loopback lets every program of every user on this computer
  use the server. Another address opens it to the network in plain HTTP:
  anyone who can watch the network can read the token and the messages, so
  the token is always required there and the settings page warns about it.
- **One owner of the session.** The single-instance lock keeps two processes
  from holding the same WhatsApp session.

## Limitations

- No TLS. Use `127.0.0.1`, or a tunnel of your own, rather than another
  address.
- An event stream (`GET`) opened with an old token stays open after a new
  token is made, until it ends; every new request needs the new token.
- With the window open, tools of one account still run one at a time, and
  something you do in the window at the same moment (opening that chat, or an
  error toast) can be mistaken for the answer to a tool call. Retry if a call
  fails oddly while you are using the window.
- The server serves one account by default (the one the window used last);
  `--mcp-account` selects others.
- Reads cover what is stored locally. History is not fetched from the phone on
  demand, and search only sees stored messages.
- Opening a chat for the first time also asks WhatsApp for group details and
  subscribes to presence, as the window does.
- Brazilian numbers with and without the extra 9 are not unified: use the
  `chat_id` from `whatsapp_list_chats` when a chat already exists.
- No media download, reactions, edits, deletion, groups management, or polls yet.
- The server looks for backend events every 20 ms, because the backend's waker
  is tied to the window.
- Events carry no request id, so tools of one account run one at a time.

## Staying current with upstream

```sh
git remote add upstream https://github.com/crmne/zapfast.git   # once
git fetch upstream
git checkout main && git merge --ff-only upstream/main
git checkout feat/mcp-server && git rebase main
cargo test --locked --all-targets
```

The changes outside `src/mcp/` are small: `src/main.rs` (the `--mcp` flags and
`run_mcp`), `src/lib.rs` (one `mod`), `src/app.rs` (the host, fed every event
and synced every frame), `src/backend.rs` (`command_sender`),
`src/settings.rs` (the `mcp_*` settings), `src/ui/settings.rs` and
`src/ui/settings/mcp.rs` (the MCP section), `Cargo.toml` (`rmcp`, hyper,
hyper-util, http-body-util, tokio's `signal` feature) and `Cargo.lock`, so
conflicts are rare.
