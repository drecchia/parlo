# MCP: parity with the branch

Read from `origin/feat/mcp` at `eb668a8da668ea998b0d595f6666777e3fac837f` (on `fork-base` `45d3b7db`). Built against `docs/specs/phase-5-6.md` and the drafts of phase 6 in `plugins/sdk/`. The stories run in a Parlo with phase 6 (`dev/p6-host`); no real client was tried yet.

To see what to port again:

```
git diff eb668a8da668ea998b0d595f6666777e3fac837f origin/feat/mcp -- docs/MCP.md src/mcp.rs src/mcp src/backend/worker/mcp.rs src/ui/settings/mcp.rs src/main.rs src/settings.rs tests/mcp_stdio.rs
```

## Files

| Branch | Here | What is not here |
|---|---|---|
| `src/mcp/server.rs`, `types.rs` | `core/src/tools.rs`, `tools.json`: names, descriptions and schemas; `answers.rs`: the answers; `time.rs` | |
| `src/mcp/bridge.rs` | `reading.rs`, `contacts.rs`, `sending.rs` | the mirror of chats, the wait for events, locked chats: the host's |
| `src/mcp/config.rs` | `permissions.rs` | judging a path (private folders, links, 64 MiB): `files.open` |
| `src/mcp/phone.rs` | `phone.rs` | |
| `src/mcp/http.rs` | `http.rs`, `protocol.rs`: sessions, versions, headers, status codes | the listener, `/mcp` only, the token, `Host`, `Origin`: `listeners@1` |
| `src/mcp.rs` | `stdio.rs`: the session and the choice of accounts | opening an account, the single-instance lock, signals: `cli@1` |
| `src/mcp/host.rs`, `token.rs`, `src/ui/settings/mcp.rs` | the manifest | all of it: the listener's page, the token, start and stop |
| `rmcp` | `rpc.rs`, `protocol.rs`, `http.rs`, `stdio.rs` | see "The protocol" |

`component/` turns deliveries into calls of the core and the core's calls into the host's.

## The protocol

Written by hand. `rmcp` 3.12 compiles for `wasm32-wasip2`, but its service starts tasks on a Tokio runtime, and in a component there is none: it panics with "there is no reactor running". It answered only with a private runtime turned by hand while the host was asked every 20 ms, so an idle server would never have been idle.

What the branch answers is kept in `core/tests/golden/`: the unchanged sources of `src/mcp/` with `rmcp` 3.12.0, over a made-up account (`world.json`), were asked everything in there, and the answers were written down.

| File | What was asked |
|---|---|
| `server.json` | the eight tools with their schemas, `serverInfo`, the instructions, every version |
| `http.json` | sessions, content types, `Accept`, versions, missing and wrong sessions, bodies that are no message, the revision without sessions |
| `stdio.json` | the same over a pipe, with wrong lines, a client that begins wrong or leaves, a cancelled call |
| `tools.json` | every tool, with good and bad arguments, under each set of permissions |

The tests ask this server the same and compare whole answers. What `http.json` and `stdio.json` ask was also asked of the packaged plugin in Parlo, as stories made from them, all but the words of the made-up account. What differs on purpose stands in the fixtures as this server says it, and is marked **Changed** below. Ids that are made up, such as a session's, are placeholders.

## Behaviours

**Tested**: *g* against the golden answers; *c* in `core/tests/server/stories.rs` or a unit test; *s* only a story in `tests/` says it; *-* it is the host's.

### Settings

| What the user sees | Carried by | Tested |
|---|---|---|
| "Enable MCP server", off by default. **Changed**: it is the plugin's own switch, which opens the listener too. One that was closed before 0.0.3 stays closed after the update, with the pipe as it was, until the user presses Open | the host | - |
| Status, "Listening on ...", "Could not start", "Off while the app lock is set" | the listener's page | - |
| Address `127.0.0.1`, port 8766, with a warning for another address; both move the server at once | `listeners@1`, `port` | - |
| "Server URL" with Copy, and the line for Claude Code | `links`, `help` | - |
| "Require access token", which may be off on loopback only | `token = "waivable"` | - |
| Copy token, New token | the host | - |
| "Let AI agents send messages", off by default | setting `allow-write` | c |
| **New**: "Folders AI agents may send files from". On the branch files over HTTP needed `ZAPFAST_MCP_ALLOW_FILES=true` when Parlo started | setting `folders` | c |
| The page and the messages of the terminal in Portuguese. The branch had them in English only | `i18n/pt-BR.json` | - |

### Over HTTP

| Behaviour | Carried by | Tested |
|---|---|---|
| `POST /mcp` opens a session with `Mcp-Session-Id`; requests, notifications and answers of the client | `http.rs` | g |
| Versions `2024-11-05` to `2025-11-25`, and `2026-07-28` without sessions; `serverInfo` is `zapfast-mcp` with Parlo's version | `protocol.rs` | g |
| 400, 404, 405, 406 and 415 with rmcp's words | `http.rs` | g |
| `DELETE` ends a session, and what it was doing | `http.rs` | g, c |
| A session ends after five minutes without use; a client that comes later gets 404 and opens another | `http.rs` | c |
| **Changed**: a session also ends when the plugin's instance does: an update, a failure. On the branch it ended with Parlo or a changed setting | sessions are in memory | c |
| **Changed**: an answer is one event with the message. rmcp put an empty event with an id and `retry` before it, for a client that resumes a stream | `serve.respond` gives whole bodies | g |
| **Changed**: `GET /mcp` answers 405. The branch held a stream open on which it never said anything. The protocol provides for 405 there, and clients go on without the stream | spec 2.12 streams no answers | g |
| A foreign `Host` or `Origin` 403, a wrong token 401, over 1 MiB 413, with the branch's words | the host; `refusal` | s |
| **Changed**: while the app lock is closed requests get 503. On the branch a computer with an app lock had no server at all | the host | s |
| Several clients at once | sessions | c |
| **Better**: tools of one account no longer wait for each other, and what the user does in the window is never taken for an answer to a tool | calls have answers of their own | c |

### On the command line

| Behaviour | Carried by | Tested |
|---|---|---|
| `--mcp`, and now also `mcp`; `--mcp-account 2`, repeated for several | `cli@1` | s |
| Only messages on standard output; the server stops when the input ends | `stdio.rs` | g |
| "There is no account 9. This computer has: 1, 2." | `chosen` in `stdio.rs` | c |
| Without an account named, the one the window used last | `chats.accounts`, `default` | c |
| **Changed**: a client that begins with something else, or leaves at once, still ends the server with an error, in words of ours instead of rmcp's internals | `stdio.rs` | g |
| Refused while Parlo's window is open. What becomes of it is the host's: it owns the lock | the host | - |
| **Changed**: `ZAPFAST_MCP_ALLOW_APP_LOCKED` is gone. Whether this may run with an app lock set is a choice the user makes in Parlo, for every plugin | the host | - |
| Ctrl-C and SIGTERM | the host ends the input | - |

### Permissions

| Behaviour | Carried by | Tested |
|---|---|---|
| Over HTTP the setting decides, and `ZAPFAST_MCP_ALLOW_SEND=false` narrows it | `permissions.rs` | c |
| Over a pipe only the environment decides: `ZAPFAST_MCP_ALLOW_WRITE`, `ALLOW_SEND`, `ALLOW_FILES`, with the same values for yes | `permissions.rs` | g, c |
| A narrower switch never widens the wider one; what cannot be read is a no | `permissions.rs` | c |
| A refused call names what to change and asks Parlo nothing | `permissions.rs` | g |
| Files over HTTP: a picked folder or `ZAPFAST_MCP_ALLOW_FILES=true` allows them, `=false` forbids them | `permissions.rs` | c |
| **Changed**: a file always comes from a folder of the settings or of `ZAPFAST_MCP_FILE_ROOTS`. On the branch, with files allowed and no folder named, any file that was not private could be sent | `folder@1` (accepted in P2) | c |

### Tools

Names, descriptions, schemas, limits and answers are the branch's (g), except:

| Tool | Changed |
|---|---|
| all | an account that is opening is waited for up to 45 seconds, as before |
| all | "ZapFast" reads "Parlo" in prose, and "Settings, MCP" is "Settings, Plugins, MCP server" |
| all | an error Parlo gives and this plugin has no words for is told by its code only |
| `whatsapp_get_messages` | `next_before` is a text of the host's. It was and is opaque |
| `whatsapp_search_messages` | without a chat, `from` and `until` apply before the limit of 50 and not after, so old messages are found too; `more_available` counts messages the user may see only |
| `whatsapp_get_messages`, `whatsapp_search_messages` | `sender_name` may be a number where the branch had `null` |
| `whatsapp_send_message`, `whatsapp_send_file` | see below |
| `whatsapp_mark_read` | tells the count that is left, as the host gives it |

### Sending

| Behaviour | Carried by | Tested |
|---|---|---|
| Checked before anything is asked: one of `chat_id` and `phone`, text of at most 16,000 characters that is not blank | `sending.rs` | g |
| A number without a chat is checked with WhatsApp; "This number is not on WhatsApp" | the host, on `outbox.send` | g |
| Not linked, not connected, blocked, announcement groups | `chats.accounts`, `chats.get`, codes | g |
| `sent` with the message's id; `pending` when it is not known whether it arrived; `send_failed` with the reason | `outbox.status` | g |
| **Changed**: agents wait their turn like every plugin. A send waits up to 45 seconds instead of 20; then it is taken back and the answer is `timeout`, says that nothing was sent, why, and when to try again | `outbox.withdraw` | c |
| **New** codes: `held` (something in Parlo stopped it), `rate_limited` (WhatsApp or the day's limit), `cancelled` | `sending.rs` | c |
| **Better**: a call the client cancels, or leaves, takes its message back if it has not left. The branch sent it. When the host only ends the delivery of a client that left, without a word to the plugin, it is the host that takes the message back, by its `cause` | `sending.rs`, `http.rs`, `stdio.rs` | c |
| When Parlo cannot tell what became of a message, the answer says to look for it before sending again | `sending.rs` | c |
| A call sent twice by the client is two messages, as before: the protocol has no name for a repeat | a new `client-token` for each | c |
| A failure of the plugin or of Parlo before the message had its turn: nothing leaves later | `cause` | s |
| An audio file goes as audio, but with a caption as a document, so that the caption is not lost; the rest by its kind | `sending.rs` | c |

### Locked chats

They are not in lists, counts, searches or `more_available`; reading, searching, marking read, a contact and a send answer word for word as for a chat or number that does not exist, by `chat_id`, number or privacy id. When the lock arrives during a call, also while a message waits for its turn, the answer is the same, without the id of a message. The host leaves them out; the plugin only gives its codes the same words. Tested: g, c, and `tests/locked.toml`.

## Security

- Every answer with words of other people carries `untrusted_content_notice` (g). No tool runs a program or changes a setting.
- Local paths, keys and pairing codes are in no answer (g). The log holds codes only.
- The plugin never sees the token, `Origin`, or what a refused request held.
- An attachment is read by the host from a folder the user picked; the plugin gets no bytes.

## Data of the branch

Nothing to move by the plugin, which finishes its adoption at once; what it moves is the host's, and the old values stay where they are:

| Branch | Here |
|---|---|
| `mcp_server` | the plugin is on, and its listener is open |
| `mcp_allow_write` | `allow-write` |
| `mcp_address`, `mcp_port`, `mcp_require_token` | the listener's page |
| `mcp-token` in the keyring | the listener's token, so clients keep theirs |

## Stories

In `tests/`, for `parlo plugin test`.

| Story | What it says |
|---|---|
| `reading.toml` | open a session, list, read, search, a contact, end it |
| `sending.toml` | off by default; sent, unknown, failed, blocked, offline |
| `waiting.toml` | taken back after 45 seconds; sent when its turn comes |
| `cut-trap.toml`, `cut-close.toml` | the crash of section 7: nothing leaves later |
| `locked.toml` | every tool, beside a chat that does not exist |
| `hidden-while-waiting.toml` | a chat locked while its message waits, by number, privacy id and group |
| `door.toml` | the token, `Origin`, `Host`, `GET`, the app lock |
| `files.toml` | from a picked folder, and nowhere else |
| `reading-mark.toml` | needs the permission |
| `pipe.toml`, `pipe-reading.toml`, `pipe-writing.toml` | the command line, its accounts and its permissions |

## To try in Parlo

1. Turn on a profile that used the branch: address, port, token and the write switch are as they were, and a client already set up works without a change.
2. Claude Code over HTTP and over a pipe, Codex over a pipe: list, read, search, send.
3. Send two messages at once to one chat: the second is taken back, and says when to try again.
4. Lock a chat on the phone while the client is connected, and ask for it.
5. Set the app lock and close it; ask over HTTP, then start `mcp` in a terminal.
6. Leave Parlo open for ten minutes: the client opens a new session by itself.
