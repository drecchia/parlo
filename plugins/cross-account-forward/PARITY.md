# Cross-account forward: parity with the branch

Read from `origin/feat/cross-account-forward` at `2a4a2e602f8bba575c604ecea3a4b2a12fc69f62` (2026-12-29). Built against `docs/specs/phase-5-6.md`. No Parlo offers those names yet, so the plugin compiles and its logic is tested, and nobody has seen it run in Parlo.

To see what to port again later:

```
git diff 2a4a2e602f8bba575c604ecea3a4b2a12fc69f62 origin/feat/cross-account-forward -- docs/CROSS-ACCOUNT-FORWARD.md src/cross_forward.rs src/cross_forward src/backend/worker/cross_forward.rs
```

## Where each file of the branch goes

| File of the branch | Here |
|---|---|
| `src/cross_forward.rs` | `core/src/lib.rs`: `MediaKind`, `MediaResend`, `Resend`, `Unsupported`, `resend_of`, `blockers`, with their tests. `core/src/job.rs`: `Job`, `Outcome`. `route`, `State` and `demo` belong to the host's dialog |
| `src/cross_forward/app.rs` | `core/src/text.rs`: `refusal_text`, `kinds_text`, the notices of `cross_forward_step`. `core/src/plugin/forward.rs`: the steps of a job. The dialog's pick, ticks, review and limits are the host's |
| `src/backend/worker/cross_forward.rs` | `core/src/job.rs`: `settled`. `core/src/lib.rs`: `cross_forward_item`. The chat's line, uploads, `voice_copy` and the checks of a chat are the host's |
| `src/cross_forward/i18n.rs` | `i18n/pt-BR.json`. The app's own words for "not connected", "blocked" and "read-only" come along in every language |
| `src/cross_forward/ui.rs` | `destinations` in `core/src/lib.rs`; the host draws the chips |
| `docs/CROSS-ACCOUNT-FORWARD.md` | the behaviours below |

In the tables, "tested" names the test: `tests.rs` is `core/src/tests.rs`, the others are in `core/tests/stories.rs`. "Host" is a rule the host keeps, which no test here can show.

## The dialog

| What the user sees | Carried by | Tested |
|---|---|---|
| With one account linked, the Forward dialog does not change | Host: it draws no chip when there is no other account | - |
| With two or more, "Send from" and one chip per linked account, with picture and name, in the accounts' order, the one on screen picked | A row of `forward.destination@1` for each linked account, from `chats.accounts`. The heading, the picture, the name and the chip of the account on screen are the host's | `each_linked_account_is_offered_and_kept_up_to_date` |
| An account that is offline is offered; one never linked, or logged out, is not | `destinations`, set again on `account.changed@1` and at each start | the same |
| Picking a chip lists and searches that account's chats, and clears the ticks and the count | Host | - |
| Chips are a radio group: Tab, Enter, Space, a name for the screen reader | Host | - |
| Under the chips: "Sent from {account} as a new message, without the Forwarded label"; in a short window it moves to the chip's tooltip | The row's `note`; the short window is the host's | `each_linked_account…` |
| A selection with a poll, sticker, view-once, live location, contact card or interactive message disables the other accounts' chips, and says which kinds, in words and in the accessible name | The row's `accepts` and `else`; the host names the kinds in its own words | `what_a_row_accepts_is_what_has_a_copy` in `tests.rs` |
| Several chats need Review, then Forward; one goes at once. The limit of the original still holds | Host | - |
| A chat that is blocked, read-only or locked cannot be ticked; "A selected chat is no longer writable" | Host | - |
| The dialog opened again starts on the account on screen | Host | - |
| The picked account goes away while the dialog is open: back to the account on screen, no ticks, "That account is no longer linked here" | Host for the pick and its words | - |

## The forward

| What the user sees | Carried by | Tested |
|---|---|---|
| The dialog closes and a toast says "Sending from {account}…" | The answer to `forward.confirmed`, then `ui.toast` | `every_chat_gets_every_copy_in_order_as_one_ticket` |
| Text goes with the same words, without link preview or mentions | `resend_of`; host | `text_and_location_are_sent_anew` |
| Photo, video, GIF, audio with its length, document, with type, name and caption; a voice message as one, with its waveform; a location with name and address | `resend_of`, `MediaResend::part` | `media_keeps_caption_type_and_name` |
| A message that declared no type takes the file's; a document without a name is called "file" | `MediaResend::part` | the same |
| A round video goes as a video, a motion photo as its photo | `resend_of`; `Content` | the same, for the video |
| A photo is encoded again; a `.mov`, a HEIC photo or audio WhatsApp does not play goes as a document | Host | - |
| A file not in the cache is downloaded first by the source account, whatever its size; nothing is sent before every file is there. **Changed**: eight at a time, not all at once | `media.ensure-local { manual }`, `Core::copies` | `every_chat…`, `a_file_that_cannot_be_had_sends_nothing` |
| A download that fails sends nothing and says why | `Refusal::Download` | `a_file_that_cannot_be_had…` |
| A kind without a copy, or a message no longer here, sends nothing and is named; so is a view-once photo of our own | `cross_forward_item`, `blockers`, `Refusal::Unsupported` | `what_has_no_copy_is_refused_by_name_and_nothing_goes`, `kinds_without_a_copy_are_named` |
| Nothing to send says so | `Refusal::Empty` | `what_has_no_copy…` |
| Every copy in the order of the selection, chat after chat; what the user types meanwhile goes after them | One `outbox.send` for each chat, with every copy as a part; the places in line are the host's | `every_chat…`, `a_long_selection_is_read_in_parts_and_keeps_its_order` |
| A file is uploaded once for all the chats | The same blob in each ticket; host | `every_chat…`, for the blob |
| The upload strip shows the file's name and progress | Host | - |
| Cancelling an upload skips that file for the next chats too, and is not a failure | Host, for tickets with the same cause; `Job::heard`, for a chat that had no ticket yet | `a_cancelled_upload_is_no_failure_and_does_not_come_back` |
| Each chat is checked again just before its copies go | Host | - |
| A chat that fails is named with its reason, or with how many of its messages did not go; the others still go | `settled`, `missed_text`; the app's words from `detail.reason` | `a_chat_that_takes_nothing_is_named_and_the_others_go`, `a_chat_answers_with_what_failed` |
| An account that is offline: "Not connected to WhatsApp" | `error_text` | `an_account_that_is_offline_is_told_at_once…` |
| A copy still pending after five seconds counts as sent | `Core::watch`, with `outbox.status { wait-ms }` | `a_copy_without_an_answer_after_a_while_counts_as_sent` |
| One toast says which chat, or how many, it reached; one more for each chat that failed | `Job::notices` | `every_chat…`, `a_chat_that_takes_nothing…` |
| Two forwards at once do not mix | A `Job` each | `two_forwards_at_once_do_not_mix` |
| Removing an account ends its forwards, with a toast. **Changed**: see below | `Job::unlinked`, on `account.changed@1` and at each start | `removing_an_account_ends_its_forwards` |
| The copy has no "Forwarded" label, and the destination's own disappearing timer applies | Host | - |
| No setting. Nothing stored beyond the messages sent. **Changed**: the job is a record until it ends | the manifest; `Job` | every story ends without a record |

## What changes for the user

1. **A forward goes on after Parlo was closed**, or after the plugin failed, within 24 hours of the click. Today it is lost in silence. Each chat has one token, so what was already handed over is found again and never sent twice (`a_forward_survives_the_end_of_everything_at_every_step`, `a_forward_survives_two_ends`). After a restart the sending account is waited for until it connects, instead of failing.
2. **What cannot be known is said.** Copies that may have left and were not answered are never sent again: "Messages that may not have been sent: {count} of {total}".
3. **A confirmation too old is said**: "Not sent to {chat}: too much time passed since you confirmed". If the account never connects again the forward waits, and this is said the next time it connects.
4. **A message edited or deleted for everyone meanwhile is not sent**, since it is no longer what the user confirmed. An edited one is told as "a message was changed after you confirmed", a deleted one by its kind. Today its state when it is read is what goes.
5. **A check before sending, such as the tone guard, may hold the copies.** The forward then ends for that chat with "The forward to {chat} waits for your answer in that chat", and the host's card is there.
6. **Removing only the account the messages came from** no longer hides what happens to chats whose copies were handed over: they go, and the end is told. Chats not reached yet are named. When nothing was handed over there is one toast, as today.
7. **Turning the plugin off** stops what was not handed over. Turned on again it does not send that by itself: it says that nothing, or which chat, was not sent.
8. **A voice message that carries no waveform** is encoded again by the host and gets one. Today its sound goes as it is, without a waveform.
9. "Could not send the file: {error}" is gone: the reason is the host's own words, after "Not sent to {chat}".

A kill between the last toast and the end of its record repeats the toast.

## What is stored

A record of the app, `job/<id of the confirmation>`, until the end was told: ids of the accounts, the chats and the messages, the chats' titles, the sending account's name, each chat's ticket and how it ended. Never what a message says. It belongs to no account, so that removing one still lets the plugin say why the forward ended.

## What the contract closed

The thirteen gaps of the first version of this file are answered in "Every gap" of `docs/specs/phase-5-6.md`. Settled since, and relied on here:

- `outbox.send` answers `needs-gesture` while `forward.confirmed` is not answered yet, and `cancelled` once it is void or over. The plugin asks again for 15 seconds on the first, and tells the user on the second.
- `outbox.status` answers `gone` for a token that never had a ticket.

A confirmation that became void before the plugin's yes, after two failures in a row, is told twice: by the dialog and by the plugin's toast. The plugin cannot tell it from one that got too old.

## Adoption

Nothing: the branch has no setting, table, key or file of its own.

## Stories

`tests/*.toml` use the steps proposed in section 10 of `docs/specs/phase-5-6.md`, which no Parlo plays yet. They have to be run, and corrected, once the host has steps A and D.

## For the trial

What no test shows. A person does these on a candidate build.

- [ ] Two real accounts: text, photo, GIF, `.mov`, HEIC, voice message, audio file, document and location, to a direct chat and a group, and what the other phone shows.
- [ ] A file that is not on this computer, and one the phone has to upload again.
- [ ] The chips with two and with five accounts, in a short window, in a light and a dark theme, in Portuguese and in a language written from right to left; the keyboard and a screen reader.
- [ ] A poll in the selection; a view-once photo of our own.
- [ ] A large video to three chats: one upload; then cancelled in the middle.
- [ ] Parlo closed in the middle of a large upload, and opened again; the same with the process killed.
- [ ] The sending account logged out, and removed, in the middle.
- [ ] Typing in a destination chat while the copies go.
- [ ] A chat blocked or locked between the tick and the send.
- [ ] The tone guard on in a destination chat.
