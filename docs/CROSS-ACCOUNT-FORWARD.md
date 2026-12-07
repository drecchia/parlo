# Cross-account forward (Parlo)

With two or more WhatsApp accounts linked in Parlo, the **Forward** dialog
can send the selected messages to a chat of another account. Nothing changes
with one account, or when the account on screen is kept.

Branch: `feat/cross-account-forward`. Issue:
[#94](https://github.com/drecchia/parlo/issues/94).

## Using it

Open **Forward** on one message or a selection, as before. With two or more
accounts linked, a row of chips under the title, above the search (and above
any external tools), reads **Send from**: one chip per linked account, with
its picture and name, the account on screen picked.

- Picking another account lists that account's chats, and the search looks
  among them. The recipients ticked so far are cleared: they belong to the
  account they were picked in, and the count goes back to zero.
- The chips are a radio group: Tab reaches them, Enter or Space picks one,
  as the dialog's rows.
- Under the chips, a line says the messages go out from the other account
  as new messages, without the Forwarded label. In a short window that line
  gives the chats its room and moves into the picked chip's tooltip.
- **Forward** (one chat) or **Review recipients** then **Forward** (several)
  sends, as in the same account.

Opening the dialog again always starts on the account on screen.

## What is sent

WhatsApp forwards natively only inside one session: a forward carries the
original's media keys and forwarding score, which belong to the account that
received it. To another account the messages are sent anew by that account:

| Message | Sent as |
|---|---|
| Text | a new text with the same words (no link preview, no mentions) |
| Photo, video, GIF | the same file uploaded again, with its caption and type |
| Audio, voice message | the same file; a voice message goes as a voice message, with its waveform |
| Document | the same file, with its name, type and caption |
| Location | a new location with its latitude and longitude, and its name and address when it had them |

Media comes from the source account's cache. A file that is not there is
downloaded first by the **source** account, as a click on its bubble would
(no size limit, since it was asked for), and only then sent by the
destination account.

Several chats are sent to one after the other, as the upstream forward does:
each chat gets every copy in order, in line behind anything else going out
to it, and a file is uploaded once, by the first chat, and the same upload
reused for the next ones. Cancelling a file's upload from its progress
strip skips that file for the next chats too, and is not reported as a
failure. A toast says the forward started ("Sending from
<account>…"); when a chat's last copy has gone, the destination account
reads what WhatsApp answered for each copy and answers for that chat. Each
chat is checked again just before its copies go, since earlier chats'
uploads can take a while. A chat that fails (read-only, blocked, locked
meanwhile, the account offline, an upload that fails, a copy WhatsApp
refused) is named in an error toast with the reason, or with how many of
its messages were not sent; the others still go. A toast says which chats it reached.

## What is not sent

Polls, stickers, view-once messages, live locations, contact cards and
interactive messages (buttons, lists) have no faithful copy. When the chat
on screen shows such a message in the selection, the other accounts' chips
are disabled, and a line under them (also the chips' tooltip and their
accessible name) says which kinds stop it, in any window size. If the source
account finds one when it reads the messages (a message not loaded in the
chat, say), nothing is sent and an error toast names the kinds. A media
download that fails also sends nothing, with the reason. Nothing fails in
silence.

## Limitations

- The copy arrives **without** the "Forwarded" label, and that label is
  never simulated: WhatsApp gives it only to a native forward.
- A copy is a new message from the destination account: it has no link to
  the original, and the destination account's own disappearing-message
  timer for the chat applies.
- Text loses its link preview card and its mentions (the mentioned people
  belong to the other account's address book); the words stay.
- A photo is re-encoded as the composer encodes one (JPEG); other files keep
  their bytes. A round video message goes as an ordinary video, and a
  motion photo as its photo alone. What the composer would send as a
  document (a `.mov` video, a HEIC photo, audio WhatsApp does not play) goes
  as a document here too.
- If the picked account is removed or logged out while the dialog is open,
  the dialog goes back to the account on screen with no recipients ticked,
  and says so; a forward under way from or to a removed account ends with
  an error toast.
- The forwarding limit of the original (five chats, one for a message
  forwarded many times) still caps the recipients, as in the same account.

## Settings, files and network

No setting of its own. Nothing is stored beyond the messages each account
sends, which its archive keeps as any message sent from the composer. The
network traffic is WhatsApp's own: a download by the source account and an
upload and send by the destination account.

## Code

- `src/cross_forward.rs`: the decisions, without I/O: same account or
  another (`route`), what each message becomes (`resend_of`, `Resend`,
  `Unsupported`), and a forward as a state machine (`Job`).
- `src/cross_forward/app.rs`: the dialog's pick, the recipients in the
  picked account, and the jobs, which move between the source and the
  destination accounts' backends.
- `src/cross_forward/ui.rs`: the account chips. The demo shows them with
  `--demo-shot forward,accounts-closed,forward-account` (another account
  picked) and `...,forward-account-blocked` (a poll, which disables it).
- `src/cross_forward/i18n.rs`: the strings (Brazilian Portuguese), falling
  back to the app's catalog.
- `src/backend/worker/cross_forward.rs`: the source account's export
  (`Command::CrossForwardExport`) and the destination account's send
  (`Command::CrossForwardSend`; per chat, `Command::CrossForwardCheck`
  before its copies and `Command::CrossForwardSettle` after them).

Integration points in upstream files are marked `// parlo: cross-account
forward`.
