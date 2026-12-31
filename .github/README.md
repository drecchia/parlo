<p align="center">
  <img src="../packaging/parlo/parlo-icon.svg" alt="Parlo logo" width="88" height="88">
</p>

<h1 align="center">Parlo</h1>

<p align="center"><strong>A WhatsApp desktop client with AI agents, APIs and transcription built in.</strong><br>An independent fork of <a href="https://github.com/crmne/zapfast">ZapFast</a> for Windows, Linux and macOS.</p>

<p align="center">
  <a href="#install"><strong>Install</strong></a> ·
  <a href="#features">Features</a> ·
  <a href="#plugins">Plugins</a> ·
  <a href="#link-your-phone">Link your phone</a> ·
  <a href="../FORK.md">How the fork works</a>
</p>

Parlo is a downstream fork of [crmne/zapfast](https://github.com/crmne/zapfast)
(MIT), a native WhatsApp client written in Rust with [egui](https://www.egui.rs)
and [fastframe](https://fastframe.dev). It keeps everything ZapFast does (no
browser engine, an encrypted archive on this computer, several numbers in one
window) and adds features the upstream declined. Each feature lives on its own
`feat/*` branch, is off by default, and is rebased onto every upstream release;
`release` is all of them together. [FORK.md](../FORK.md) describes the branches.

What Parlo adds:

- **AI agents and other programs can use your WhatsApp**: an MCP server, an
  HTTP API, and external tools (webhooks and Orca bots).
- **Speech to text**: voice messages and recorded calls, through the provider
  you choose.
- **Help with what you read and send**: translation and a tone guard.
- **Nothing lost**: deleted messages and earlier versions of edits stay on this
  computer.
- **Several accounts**: forward from one linked account to a chat of another.

Every key goes to the OS keyring, and texts or audio leave this computer only
for the endpoint you configured.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshot-light.png">
  <img src="../docs/screenshot.png" alt="Parlo showing a conversation with an attachment, voice messages, reactions, a quoted reply, and a link preview">
</picture>

## Features

The animations come from the app's offline demo (`--features demo`), with
sample chats and no real contacts. The detailed documents live next to the
features' code, so their links work on the `release` branch.

### MCP server

<img src="readme/mcp-1.gif" alt="Settings › MCP: enable the server, its address and port, and the access token" width="800">

A [Model Context Protocol](https://modelcontextprotocol.io) server lets MCP clients (Claude, Codex, Orca) read your chats and, if you allow it, send messages through the linked account. **Settings › MCP** serves it from the open app over Streamable HTTP (`http://127.0.0.1:8766/mcp` by default, address and port configurable, bearer token in the OS keyring); `zapfast --mcp` serves it over stdio while the app is closed. Off by default, and read-only until you allow sending.

See [docs/MCP.md](../docs/MCP.md).

### Voice message transcription

<img src="readme/remote-transcription-1.gif" alt="Transcribe from a voice message’s menu, the transcript in the bubble, the provider in Settings and auto-transcription of a chat" width="800">

Transcribes voice messages through an OpenAI-compatible provider (OpenAI, Grok, Gemini or a local server). It is a plugin: turn it on in **Settings › Plugins** and pick the provider there; the API key stays in the OS keyring. Right-click a voice message and choose **Transcribe**: the audio goes only to the endpoint you configured, and the transcript shows inside the bubble, under the player. A failure shows there with **Try again**.

**Auto-transcribe incoming voice messages**, off by default, transcribes each voice message that arrives from someone else while Parlo runs, two at a time per account. Every such audio goes to the provider, which may cost money. History, older chats opened later and your own voice messages are never sent. With the setting off, one chat can still be chosen from its info panel or from the chat list's right-click menu; the choice is kept on this computer for that account.

Everything it does: [plugins/transcription/PARITY.md](../plugins/transcription/PARITY.md).

### External tools

<img src="readme/external-tools-1.gif" alt="Forward dialog with tools, a prompt for the tool, an answer only you see, and Settings › External tools" width="800">

A plugin, off until you turn it on in **Settings › Plugins**. The Forward dialog sends selected messages (text, images, video, audio) to a webhook or an Orca bot, with an optional prompt; the answer comes back as a draft in the message box. You can also mention a tool with `@` in the message box: nothing goes to the chat, and only you see the answer, with Copy and Approve.

In a chat where you allow a tool, a contact who mentions it with `@` gets its answer without a click of yours.

Everything it does: [plugins/external-tools/PARITY.md](../plugins/external-tools/PARITY.md).

### HTTP API

<img src="readme/http-api-1.gif" alt="Settings › HTTP API: the switch, the address and the port" width="800">

Off by default. Other programs queue text, photos, videos, audio and voice messages to a chat. Settings sets the address (`127.0.0.1` by default) and the port; the bearer token stays in the OS keyring, and `GET /swagger.json` describes the API. Sends are paced like a person: a preparation time per message, intervals per account and chat, quotas per minute, hour and day, and rest periods during which nothing is sent.

See [docs/HTTP_API.md](../docs/HTTP_API.md) and [docs/HTTP_API_PACING.md](../docs/HTTP_API_PACING.md).

### Message history

<img src="readme/message-history-1.gif" alt="Settings › Message history and the Message versions dialog with a word diff" width="800">

A plugin, off until you turn it on in **Settings › Plugins**. Keeps what others delete for everyone and every earlier version of an edited message (yours too), if this computer received it first, in the encrypted archive. The bubble's menu shows the original under it, an edit as a word diff, and every version in a dialog. Settings sets how long versions stay (7, 30 or 90 days, never, or a number). No network access.

Everything it does: [plugins/message-history/PARITY.md](../plugins/message-history/PARITY.md).

### Call recording and transcription

<img src="readme/call-transcription-1.gif" alt="A call recording for transcription, the transcript under the call in the chat, and the Recorded calls dialog" width="800">

Two switches, both off by default. **Recording**, behind a consent warning, records the voice of the calls that run on this computer; on its own it sends nothing. **Transcription** sends each recording after the call to an OpenAI-compatible provider. Audio, details and a Markdown transcript go to a folder you pick. The transcript previews under the call in the chat and on the Calls page, and a chat's menu lists its recorded calls (play, save a copy, open the transcript). Pause on the call screen.

See [docs/CALL-TRANSCRIPTION.md](../docs/CALL-TRANSCRIPTION.md).

### Translation

<img src="readme/translation-1.gif" alt="Translate one message from its menu, then a whole chat translated both ways, with the translation of what you send waiting for approval" width="800">

A plugin, off until you turn it on in **Settings › Plugins**. Translates messages through a language model (OpenRouter or an OpenAI-compatible endpoint). Per chat, what arrives shows translated under each message, and what you send is held, translated and sent with or without your approval. Any message can also be translated on demand from its menu. The key stays in the OS keyring.

Everything it does: [plugins/translation/PARITY.md](../plugins/translation/PARITY.md).

### Cross-account forward

<img src="readme/cross-account-forward-1.gif" alt="The Forward dialog with an account picker, and a poll that cannot go to another account" width="800">

A plugin, off until you turn it on in **Settings › Plugins**. With two or more accounts linked, the Forward dialog picks the account to send from. To another account the messages go out as new messages from it: text, photos, videos, audio and voice messages, documents and locations. Media missing from the cache is downloaded first. Polls, stickers, view-once, live locations, contact cards and interactive messages are refused, with their kinds named. No setting.

Everything it does: [plugins/cross-account-forward/PARITY.md](../plugins/cross-account-forward/PARITY.md).

### Tone guard

<img src="readme/tone-guard-1.gif" alt="Settings › Tone guard, a text blocked in red with Rewrite and Delete, and the tone guard chip of a chat" width="800">

A plugin, off until you turn it on in **Settings › Plugins**. Each text you send in a guarded chat (every chat, or the ones you pick) is first checked against a communication scenario you write in its settings. A rejected text is not sent: it stays above the message box in red with the reason, with **Delete** and, in the mode that allows it, **Rewrite**, whose suggestion is checked again when sent. OpenAI-compatible endpoints (OpenRouter by default), keys in the OS keyring, mentions masked before they leave.

Everything it does: [plugins/tone-guard/PARITY.md](../plugins/tone-guard/PARITY.md).

### Shared language model providers

**Settings › Providers** keeps one list of language model providers (name,
type, OpenAI-compatible endpoint, API key in the OS keyring) for the features
to pick from. See [docs/LLM-PROVIDERS.md](../docs/LLM-PROVIDERS.md).

## Plugins

A plugin is a small program that adds something to Parlo: a line under a
message, an item in a menu, a check before a text leaves. You turn it on in
**Settings › Plugins** and remove it when you like, without touching the rest
of Parlo. Transcription, translation and the tone guard are plugins that come
with Parlo. If you used them as built-in features, Parlo tells you once: they
stay off until you allow them, and then go on with your settings, your keys and
what they had already done.

**Anyone can write one, package it and give it to others.** With this
repository, [rustup](https://rustup.rs) and Python, three commands take you
from an idea to a plugin in your Parlo:

```sh
python plugins/sdk/scripts/new.py you.first "First" ../first        # a plugin that already works, for you to change
python plugins/sdk/scripts/package.py ../first                      # builds it, also as one file to share
parlo plugin dev ../first/target/packages/you.first --profile real  # hands it to Parlo, again at every build
```

Then open **Settings › Plugins** and press **Install…** beside it. To share it,
send the file `../first/dist/you.first-0.1.0.parlo-plugin` that the second
command made: the other person picks it with **Install from a file…**. Or
publish it in a GitHub repository: people paste its address in **Add from
GitHub…**, Parlo tells them in Settings when there is a newer version, and
they install it with a click. (`parlo` is the program you downloaded, whatever
its file is called.)

| A plugin can, **today** | |
|---|---|
| **Read messages** | as they arrive or are sent, and those you point it at |
| **Intercept what you send** | change a text, an edit or a caption before it leaves, or hold it until you decide |
| **Turn voice into text** | send a voice message to the transcription provider you chose |
| **Ask a language model** | through the providers you set up; it never sees your keys |
| **Add to the screen** | items in the menus of messages and chats, content under messages and above the message box, dialogs |
| **Have settings and keep data** | settings Parlo draws, for the app or for one chat, and records in the encrypted archive |

| **Planned**, not there yet | |
|---|---|
| **Capture a call's sound** | to record or transcribe it |
| **Capture a call's video** | an idea still to be designed |
| **Transform audio** | change a voice message before it is sent; still to be designed |
| **Send messages by itself** | off until you allow it, with a limit on how many, or propose one for you to approve. WhatsApp can ban numbers that send automatically |
| **Reach other programs** | web services, commands, files in a folder you pick |
| **Run at a set time, and see edited and deleted messages** | reminders, message history |

**You stay in charge.** A plugin runs in a sandbox: it cannot open your files
or reach the internet by itself, only ask Parlo for the things above. It does not
run until you have seen what it asks for and allowed it, in every chat or only
in some. Chats you locked stay hidden from it unless you say otherwise.
One that comes from a file was checked by nobody: install it only if you trust
who made it. The way plugins talk to Parlo still changes, so a plugin may have
to be built again for a newer Parlo.

Start here: [write your first plugin](../plugins/README.md) ·
[what plugins can do, in full](../docs/PLUGINS.md) · skills for coding agents
to [create](../.claude/skills/create-parlo-plugin/SKILL.md),
[port](../.claude/skills/port-parlo-feature/SKILL.md) and
[review](../.claude/skills/review-parlo-plugin/SKILL.md) a plugin.

## Install

Parlo has no installer and no automatic updates. GitHub Actions builds it from
`release` after every green build and publishes it on the
[Releases](https://github.com/drecchia/parlo/releases) page, one release per
version (`v<version>`), no sign-in needed:

| Platform | File |
|---|---|
| **Windows x86_64** | `parlo-windows-x86_64-<version>.exe` |
| **Linux x86_64** | `parlo-linux-x86_64-<version>.tar.gz`, with `parlo` inside. Needs glibc 2.36 or newer (Debian 12, Ubuntu 22.04). |
| **macOS and others** | Build from source. |

`SHA256SUMS-*.txt` beside them hold the checksums. A newer build of the same
version replaces the files; About shows the exact commit. The same files stay
as artifacts of the [Windows build](https://github.com/drecchia/parlo/actions/workflows/fork-windows.yml)
and [Linux build](https://github.com/drecchia/parlo/actions/workflows/fork-linux.yml)
runs for 30 days (signed in to GitHub). Parlo shares the profile, the linked
account and the single-instance lock with an installed ZapFast, so close one
before you open the other.

To build from source, install the dependencies listed in ZapFast's
[Getting started](https://zapfast.rocks/getting-started/), then:

```sh
git clone https://github.com/drecchia/parlo.git
cd parlo
git checkout release
cargo build --release --locked   # target/release/zapfast(.exe)
```

On Windows, the bundled OpenSSL and Opus need a full Perl (Strawberry Perl)
and CMake; `.claude/skills/fork-release/SKILL.md` has the details.

## Link your phone

1. Open Parlo. It shows a QR code.
2. On your phone, open WhatsApp, then **Settings**, **Linked devices**,
   **Link a device**, and scan the code. Or click **Link with phone number**
   and enter the eight-character code on your phone.
3. Your recent chats arrive from the phone. Older messages follow as you
   scroll up.

The link survives restarts, and your phone does not need to stay online to
read what Parlo has already stored. ZapFast's
[How it links](https://zapfast.rocks/how-it-links/) explains the details.

## Guides and help

Everything that is not a Parlo feature works as in ZapFast, whose guide lives
at **[zapfast.rocks](https://zapfast.rocks/)**: messages, stickers, polls,
shortcuts, settings, themes and the app lock.

Report a bug or propose a feature of Parlo in
[this repository's issues](https://github.com/drecchia/parlo/issues). Read
[CONTRIBUTING.md](../CONTRIBUTING.md) first. To look at the interface without a
WhatsApp account, run:

```sh
cargo run --features demo -- --demo
```

[AGENTS.md](../AGENTS.md) describes the architecture, [DEMO.md](../DEMO.md) the demo
pages and screenshots, and [FORK.md](../FORK.md) the branches of the fork.

## Credits

Parlo is built on [ZapFast](https://github.com/crmne/zapfast) by
[Carmine Paolino](https://github.com/crmne), under the MIT License; most of the
code, and all of the app that is not listed above, is theirs. ZapFast uses
[whatsapp-rust](https://github.com/oxidezap/whatsapp-rust),
[egui](https://www.egui.rs), [fastframe](https://fastframe.dev), the
[Inter](https://rsms.me/inter/) typeface and Noto Color Emoji (OFL), and
[Lucide](https://lucide.dev) icons (ISC), also used for the chat wallpaper
doodles. The notification sounds are [Pidgin](https://pidgin.im)'s, under the
GPL-2.0 (see `assets/sounds/`).

Parlo is an unofficial client and is not affiliated with WhatsApp, Meta or the
ZapFast project. Using an unofficial client may be against WhatsApp's terms of
service and could get an account suspended. Use it at your own risk. WhatsApp
is a trademark of WhatsApp LLC.

Licensed under the [MIT License](../LICENSE).
