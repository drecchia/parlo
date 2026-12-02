# Message history (Parlo)

Parlo can keep what someone deleted for everyone, and every earlier version
of an edited message, on this computer. It is off by default.

Branch: `feat/message-history`. Issue:
[#46](https://github.com/drecchia/parlo/issues/46).

## What is kept

- **Edited messages, ours and others'.** Every edit sets aside the text or
  caption it replaced, numbered from 1. A WhatsApp edit changes only text or
  a caption (whatsapp-rust hands the worker a new message that
  `Content::keep_local_paths` merges with the old media), so an edited
  version is always text, plus the media it already had.
- **Messages someone else deleted for everyone.** The whole message as it
  was (text, caption, media, preview picture, protobuf) becomes the last
  version. Our own deletions keep nothing.
- **Only what this device had first.** A message that arrives already
  edited or deleted (history sync from the phone, or one Parlo never
  received) has no earlier version, and still shows "This message was
  deleted".
- **Media is never fetched afterwards.** A deleted message's file stays in
  the media cache if it had been downloaded; otherwise the version says
  "Media was not downloaded" with the kind of media, the file name and the
  size when it has them.

With the setting off, nothing changes: a deletion forgets the original
protobuf and preview picture and removes the cached file, as before.

## Seeing it

Right-click a message (a long press on a touch screen) and choose **Show
original message**. It appears only when the message has a kept version.
A band opens under the bubble's content, in a smaller type on a fainter
ground:

- **Deleted:** "Original" and the message as it was: its text, or its media
  as a bubble draws it (the voice or audio player, the video with its
  picture, the document with Open and Save as), with its caption.
- **Edited:** "Previous version" and the word diff with the text now:
  what left struck through in red, what came in green.
- With more than one version, **See all versions** opens a dialog listing
  each version, its diff with the one before, and when it was edited or
  deleted.

**Hide original message** in the same menu closes the band. The original is
local: it is never sent, forwarded, replied to, reacted to, or receipted.

## Settings

Settings > **Message history**:

- **Keep history of deleted and edited messages** (off by default).
  Turning it off deletes every kept version, and the cached files only they
  held, at once, in every linked account.
- **Delete kept versions after**: 7, 30 (the default) or 90 days, **Never
  delete**, or **Other…** with a number of days (1 to 36,500). The time
  counts from the edit or deletion. A new choice applies at once to what is
  already kept.

Expired versions are deleted when Parlo starts, when the setting changes,
and then once a day while it runs.

## Files and storage

- Settings file: `message_history` (bool) and `message_history_days`
  (number, or `null` for never).
- Each account's encrypted archive (`state/accounts/<id>/archive.db`):
  - `message_revisions`: chat, message id, version number, kind (`edited`
    or `deleted`), the content as JSON, for a deletion its protobuf and
    preview picture, mentions, and the time it was set aside.
  - `message_history_files`: cached files kept only for a deleted
    message's version, released when no version or message points at them.
  - meta keys `message_history`, `message_history_days`,
    `message_history_purged`.
- SQLite triggers on `messages` write the versions, so every path an edit
  or a deletion takes into the archive (live, history sync, another of our
  devices, an edit sent from here, a privacy-id chat merged into a phone
  number) is covered by one rule. Removing a message or a chat removes its
  versions.

No network access: the feature reads what the device already received.

## Limitations and risks

- **Privacy.** It keeps what the sender chose to delete. The archive is
  encrypted with the key in the OS keyring, like the rest of the history,
  but anyone who can open Parlo on this computer can read kept versions.
- **Disk.** Deleted media that was downloaded stays in the cache until its
  version expires or the setting is turned off.
- **Not retroactive.** Only edits and deletions that arrive while the
  setting is on are kept.
- **Cache clearing wins.** Emptying the media cache (Settings > Storage)
  removes kept files too; the version then reads "Media was not
  downloaded".
- **Albums.** A photo drawn inside an album's tile grid shows no band; its
  menu still opens and closes it, and the band shows once the album is
  drawn as separate messages (while selecting, for one).
- **Translations.** The new texts are in English until the maintainer
  regenerates the catalogs.
