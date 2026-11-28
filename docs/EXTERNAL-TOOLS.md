# External tools

A fork feature (`feat/external-tools`). Select messages, press **Forward…**,
and pick a tool under **Tools**, above the chats. The next step shows the
tool and an optional **Prompt**; **Send** (or Ctrl+Enter) sends, **Back**
returns to the list. The tool gets the messages; with **Answer** on, its
answer comes back as a draft in the message box of the chat the messages
came from. ZapFast never sends the answer: you read it, edit it, and send it
yourself.

Tools are listed in **Settings → External tools**. Each has a kind, a name,
a target and the **Answer** switch. A row without a name or target is kept
but not offered.

The text and media of the messages you pick leave ZapFast for the tool.
Every send starts with your click; nothing is sent on a schedule or by
itself.

## What a tool receives

The text is what Ctrl+C copies from a selection: one line per message,
`[time] Name: text`, with markers such as `[photo]` or `[voice message, 0:12]`.

Pictures, videos, GIFs, audio and voice messages also go as files. ZapFast
downloads any that are not downloaded yet before it sends. Documents and
stickers stay as their markers in the text.

The **Prompt**, up to 4,000 characters, tells the tool what to do with these
messages, such as "Summarize this negotiation and open a ticket". The prompt
goes in a field of its own, apart from the messages, and a tool that does not
know it can ignore it. Left blank, the tool gets exactly what it got before
the field existed. **Back** keeps what you typed; the field starts empty each
time the dialog opens.

## Webhook

The target is a URL: HTTPS, or HTTP only to this computer (`localhost`,
`127.0.0.1`, `::1`). Put any key in the URL itself, such as
`https://example.com/hook?key=…`. ZapFast uses the Settings proxy, sends no
cookies and follows no redirect.

- Text only: `POST` with `Content-Type: application/json` and the body
  `{"text": "…"}`, or `{"text": "…", "prompt": "…"}` with a prompt.
- With media: `POST` as `multipart/form-data`, a `text` field, a `prompt`
  field when there is a prompt, and one `file` part per file, named `1.jpg`,
  `2.ogg`… in the messages' order, with the file's MIME type.

The answer is the response body: the `text` field of a JSON body, or a plain
text body as it is. An empty answer, or a JSON body without `text`, means
there is nothing to put in the message box. Answers over 64 KiB are refused.
The tool has 5 minutes to answer. Any status other than 2xx shows as an
error naming only the status.

## Orca bot

The target is the name of a bot of the Orca app on this
computer, as `orca bot list` shows it. ZapFast runs the Orca CLI
(`ORCA_CLI_COMMAND`, else `orca`, or `orca-ide` on Linux):

1. `orca orchestration send --from parlo --to bot:<name> --type handoff
   --chat new --full` hands the bot the text in a new chat of its own. With a
   prompt, the message is `Prompt:`, the prompt, a blank line,
   `Forwarded messages:` and the text; without one it is the text alone.
   Media is not attached: the message lists the paths of the downloaded files
   on this computer, and the bot sees them only if its own tools can read
   files. The message ends with a note asking the bot to answer in the chat
   and not with `orca orchestration reply` (see below).
2. With **Answer** on, `orca agent read <chat>` reads that chat every 2
   seconds, for up to 5 minutes, until the bot's turn is done; what the bot
   said after the message is the answer. Without **Answer**, or when time runs
   out, the answer stays in the bot's chat in Orca.

Parlo runs outside any Orca terminal, and current Orca (1.4.282 when this
was written) refuses orchestration mail from outside one unless the command
names its sender (`no_active_sender_terminal`). So Parlo names itself
`parlo`, a name no Orca terminal has. Orca keeps no mailbox for it and cannot
make one from outside a terminal: `orca orchestration check --terminal parlo`
is refused with `stable_pane_required`, and a bot that mails its answer with
`orca orchestration reply`, as Orca tells it to, gets `terminal_not_found`
and says so instead of answering. So Parlo reads the answer from the bot's
chat, and the note at the end of the message asks the bot to answer there.
Earlier versions made a Run with `orca orchestration run-create` and waited on
its inbox; Orca now refuses that from outside a terminal too.

Parlo runs the CLI without the `ORCA_*` caller identity it may have inherited
from an Orca terminal (such as `ORCA_TERMINAL_HANDLE` or `ORCA_ENVIRONMENT`),
so the mail always comes from `parlo` and goes to the bot on this computer.

When Orca refuses, the error shows Orca's own reason: its error code and
message, such as `Orca refused the message for BabyShark:
no_active_sender_terminal: …`, and the log has the same line.

Risk: Orca documents no sender identity for programs outside a terminal.
Its own refusal says to pass `--from` with one's own terminal handle; a name
of one's own works today, as it does for the Telegram Bridge plugin
(`plugin:telegram-bridge`), but a later Orca may refuse it, and the error then
names Orca's reason. The note asking the bot to answer in the chat is a
request, not a rule: a bot that still tries `orca orchestration reply` answers
with a note that the reply failed. Orca's documented way for any tool to start
a bot is a webhook (through Orca Cloud, set up in the bot's chat), which a
Webhook tool can call; Orca's docs describe it as starting an automation, not
as returning the bot's answer.

## What is not logged

ZapFast logs no target, message text, file path or answer. Its errors name
only the tool and an HTTP status, or the tool and Orca's reason, which names
Orca's commands and handles, never the message.
