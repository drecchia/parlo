# Message history: parity with the branch

Read from `origin/feat/message-history` at `9f766c91e05ddbcbaadbbd812c596592d0556341` (2026-12-29). Built against `docs/specs/phase-5-6.md`, sections 2.3, 2.4, 2.5, 2.8, 2.9 and 9, with the feature `phase-5` of the SDK. **No Parlo offers those names yet**, so the plugin compiles and its core is tested, but it has never run in Parlo.

To see what to port again:

```
git diff 9f766c91e05ddbcbaadbbd812c596592d0556341 origin/feat/message-history -- docs/MESSAGE-HISTORY.md src/message_history.rs src/archive/message_history.rs src/backend/worker/message_history.rs src/ui/conversation/message_history.rs src/ui/settings/message_history.rs
```

## Where each file of the branch goes

| File of the branch | Here |
|---|---|
| `src/message_history.rs` | `core/src/lib.rs`: `Setting`, `RevisionKind`, `Revision`, the constants. `core/src/content.rs`: `text_of`. `core/src/diff.rs`: `Piece`, `tokens`, `word_diff`. The window's `Store` is replaced by the trees the host keeps and the record `open` |
| `src/archive/message_history.rs` | `core/src/record.rs`: the conditions of the triggers (`revision_of`), the version's number, the expiry. Tables, meta keys and the list of held files are replaced by the change log and records with blobs |
| `src/backend/worker/message_history.rs` | `core/src/plugin.rs`: the entry, the expiry at start, once a day and when the setting changes. `hold_deleted_media` is the host's |
| `src/ui/conversation/message_history.rs` | `core/src/view.rs`: menu, band, dialog, the line for media that was not downloaded. The drawing is the host's |
| `src/ui/settings/message_history.rs` | `parlo-plugin.toml`. The controls, and the check of a typed number (`parse_days`), are the host's |
| `docs/MESSAGE-HISTORY.md` | the behaviours below |
| `src/app.rs`, `src/model.rs`, `src/demo.rs`, `src/settings.rs`, `src/archive.rs`, `src/backend.rs`, `src/backend/worker.rs`, `src/ui/conversation.rs`, `src/ui/dialogs.rs`, `src/ui/settings.rs` | insertion points; nothing to port |

## Behaviours

"Proof" is a test of `core/`: `record`, `view`, `diff`, `lib` are the unit tests beside those files, `stories` is `core/tests/stories.rs`, which also ends the instance at every call. **Host**: a rule or a drawing of the host, and nothing here proves it. **Changed**: a user can notice.

### What is kept

| Behaviour | Carried by | Proof |
|---|---|---|
| Off by default; off, nothing is kept | manifest, `when`; core checks again | `record` `off_keeps_nothing_…` |
| Every edit of a text or caption keeps what it replaced, ours too, numbered from 1 | `message.edited`; `revision_of` | `record` `a_message_edited_twice_…`, `our_own_edits_…` |
| A change that leaves the text alone is no version | host; core checks again | `record` `a_caption_edit_…` |
| A message someone else deleted for everyone is kept whole, as the last version | `message.revoked` | `record`, `stories` `a_deleted_photo_…` |
| Our own deletion keeps nothing, but the versions its edits left stay, and so does the menu | core | `record`, `stories` `our_own_deletion_…` |
| A message that arrives edited or deleted has nothing earlier | host: only a change of a stored message is logged; a previous `revoked` is no version | `record` |
| Calls, timer notices, phone-only and unsupported messages are never versions | core | `record` |
| Every path of an edit: live, history sync, another device, sent here, a merged privacy id | host, 2.3 rule 1 | Host |
| A deleted message's downloaded file stays; nothing is fetched afterwards | the entry's `blobs`, which the record takes over | `stories` `a_deleted_photo_…`, `a_deletion_cut_…` |
| Its preview picture stays | the same; only beside a file, since nothing draws it alone | the same |
| A file another message also uses is not deleted with the version | host: a record has its own blob | Host |
| Emptying the media cache removes kept files too. **Changed**: they stay, and Settings says how much plugins keep | host (spec, 8.7) | Host |
| Removing a message or chat removes its versions; a merged privacy id keeps them | host, S8. An entry for a message that is gone is dropped | `stories` `a_message_removed_…`; the rest Host |
| An entry delivered twice, or a crash at any point, keeps each version once | the key comes from the entry, `if-absent` | `stories` `an_edit_cut_…`, `a_deletion_cut_…` |

### Seeing it

| Behaviour | Carried by | Proof |
|---|---|---|
| "Show original message" with an eye, only on a message with a kept version; "Hide original message" with a crossed eye while open | `message-menu`: stored "Show", and over it "Hide" for the session | `stories` `an_edited_message_…` |
| The same menu in the list of starred messages | host | Host |
| A band under the content, on a fainter ground | `message-band` | Host |
| In a smaller type | `small` | `view`; the drawing Host |
| Deleted: "Original", when, and the text, selectable, with markup | `Text { markup }` | `view`; the drawing Host |
| Deleted media: the player, the video, the document with Open and Save as, its caption after it, and no reply, reaction, copy or forward | `MessagePreview` without its caption | `view` `a_downloaded_original_…`; the drawing Host |
| Not downloaded: "{what} · Media was not downloaded · name · size" | core. **Changed**: a document says its name once, today twice | `view` `media_that_was_never_…` |
| Other content without a text says what it was | core (`summary`) | `view` `every_label_…` |
| Edited: "Previous version", when, and the word diff with the text now | core | `diff`, `view` `an_edit_shows_…` |
| What left in red and struck through, what came in green, each on a tint of its colour | `tone`, `background`, `strike` | `view`; the drawing Host |
| A pair of texts too long to compare is one removal and one addition | core | `diff` `a_huge_text_…` |
| "Today", "Yesterday at", the weekday or the date | host, `{ at, style }` | Host |
| "See all versions" with more than one: each version with its diff from the one before and when it changed, then "Current version" unless it was deleted | `dialog`, `List` | `view` `the_dialog_ends_…`, `stories` `an_open_band_…` |
| An open band and an open dialog follow the next edit or deletion | record `open`; `ui.open` without a cause. **Changed**: a dialog follows only while the instance that opened it runs (5 minutes without work) | `stories` `an_open_band_…` |
| The band closes with "Hide", when its versions go, and when Parlo closes | session trees; the record `open` is forgotten at start | `stories` `closing_parlo_…`, `turning_it_off_…` |
| The dialog is 460 points wide and scrolls at 60% of the window; Close and Escape | host | Host |
| An entry's title in the dialog stands above its own frame. **Changed**: a tree has no frame | nothing | missing |
| A photo in an album's grid shows no band until the album is taken apart. **Changed**: the band is under the album, for its first photo | host, S7 | Host |
| Nothing in it is sent, forwarded, replied to or receipted | the plugin has no such capability | manifest |
| A tree over the host's limit. **New**: the texts without the diff, then cut with "…" | core (`Fit`) | `view` `what_is_cut_fits_…`, `stories` `texts_too_long_…` |

### Settings

| Behaviour | Carried by | Proof |
|---|---|---|
| "Keep history of deleted and edited messages", off, with its explanation | `bool` | manifest |
| **Changed** in 0.0.3: the switch is the plugin's own. Off, it keeps nothing new, and what was kept stays until the plugin's data is removed. Before: turning it off deletes every version and file at once, in every account, also when it is on again a moment later | `settings.changed`; record `off`; `sweep` | `stories` `turning_it_off_…`, also cut at every call, `turned_off_and_on_again_…` |
| "Delete kept versions after": 7, 30 (the default), 90 days, "Never delete", "Other…" | `enum@1` | `lib` `the_days_count_…` |
| It is shown only while the history is on. **Changed**: it is greyed out | `enabled-when` | Host |
| "Other…" asks for a number of days, 1 to 36,500; a wrong one says so and changes nothing. **Changed**: the host's words, and "Days" is a row of its own | `integer@1`, `shown-when` | Host |
| A new choice applies at once to what is kept | `settings.changed`; `sweep` | `stories` `versions_expire_…` |
| Expired versions go at start and once a day, counted from the edit or deletion | `app.started@1`, `schedule.set`; `expired` | `stories` `an_expiry_cut_…`, `record` `versions_expire_…` |
| A message that loses only its older versions keeps the rest, with their numbers | core | `record`, `stories` `a_message_that_loses_…` |
| Searching Settings for "Message history" finds it | host | Host |

### Texts

Every text is in `i18n/pt-BR.json`; `view` checks each label the code makes. The other languages have what the branch has: the names of kinds and the days. The rest reads in English there, as in the branch today.

## New with the plugin

- Kept files count against 512 MiB per plugin; today only the disk is the limit. With no room left, a deleted message is kept without its file and says "Media was not downloaded".
- Disabling the plugin hides the versions and stops the log, but does not delete what is kept, nor expire it. The setting does. On again, it expires what is due and sets every menu again.
- The original protobuf and the mentions, kept today and never shown, are not kept. A mention in an original so reads as its number, as in the branch.
- An entry of the log that keeps failing is set aside by the host: that one change has no version.

## Records and what they are for

| Record | Of | Value |
|---|---|---|
| `v/<seconds, 12 digits>/<seq, 20 digits>` | the message | `Revision { number, kind, content, at }`, `at` in seconds; blobs `file` and `thumbnail` of a deleted one |
| `v/<seconds, 12 digits>/legacy-<number, 10 digits>` | the message | the same, adopted |
| `open` | the message | `true` while its band is open, since the band outlives the instance |
| `off` | the app | when the history was last turned off, in seconds: nothing from before is kept |
| `redraw` | the app | goes up at `ready` and after an adoption |
| `drawn` | the account | the `redraw` its menus were last set for; an account that opens later catches up at `app.started` |

## Adoption

The host moves the settings and hands over the rows; `core/src/plugin/adopt.rs` files them after `ready`. Proof: `stories` `what_the_branch_kept_…`, cut at every call, and `rows_offered_again_…`.

| Old | New |
|---|---|
| settings `message_history`, `message_history_days` | whether the plugin is on; `retention` `7`, `30`, `90`, `never` for `null`, else `other` with `days` |
| a row of `message_revisions` | item `message-history.versions`, oldest first: `{ message, number, kind, content, at, blobs? }`, `at` in milliseconds. It becomes a record under its `legacy` key; past its retention it is left out |
| the file of a deleted one, `content.media.path`, and `message_history_files` | `blobs.file` |
| column `thumbnail` | `blobs.thumbnail` |
| columns `raw`, `mentions` | not taken over: never shown |
| triggers `message_history_edit`, `message_history_revoke`, `message_history_follow`; meta keys `message_history`, `message_history_days`, `message_history_purged` | left to the host |

A version kept here before the older ones were filed gets the next number after them.

When the user turns the history off, the host deletes the rows and files in the old tables too, also after a restart (`src/plugins/legacy/history.rs`). What could not be kept whole (a row that is not understood or too large, a file without room) is said with `skipped`, and the host keeps where it was.

## Stories

`tests/*.toml`, in the format of `docs/specs/phase-5-6.md`, section 10: an edit, its band and the dialog; a deleted photo cut while it is filed, a document that was not downloaded and a message of ours; off, on and off again with two accounts; the retention. No Parlo plays these steps yet.

## For the trial

What no test shows. A person does these on a candidate build, on a copy of a profile that used the branch.

- [ ] The band and the dialog in a light and a dark theme, in Portuguese and in a language written from right to left.
- [ ] A deleted voice message plays, a video plays, a document opens and saves, from the band.
- [ ] A photo of an album, edited and deleted.
- [ ] The menu in the chat and in the starred messages, with the keyboard and a screen reader.
- [ ] An edit and a deletion made on the phone while Parlo is closed.
- [ ] A deletion of our own, on the phone and here.
- [ ] Two accounts; turning it off with many versions kept.
- [ ] "Other…" with a wrong number.
- [ ] Emptying the media cache, then opening a kept original.
- [ ] The versions the branch had kept, their files among them.
