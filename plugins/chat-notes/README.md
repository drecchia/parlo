# Chat notes

Your own notes about a chat, such as "prefers to be called in the afternoon". Only you see them. They stay on this computer: the plugin sends nothing and has no access to the network.

## Using it

- **Notes**, in the menu of a chat, opens its notes: write a new one, edit, pin or remove. Pinned ones come first, then the newest. Removing asks once more.
- **Add to notes**, in the menu of a message, makes a note with a short quote of it and opens it, to write something beside it. The message then has "In your notes" under it, until its sender edits it; the note stays. A message has one note: the same click again opens that one.
- A chat with notes has a pen beside its name, at the top of the chat. In the chat list, rest the pointer on the chat to read the same.
- **Search**, in the same dialog, looks in the notes, their quotes and the names of the chats, in every chat and account the plugin is on for. An empty search shows all notes.
- **Copy as Markdown** puts everything the search found in the clipboard. This is the only way a note leaves the plugin, and only on your click.

## What happens to the notes

| When | The notes |
|---|---|
| You clear the chat | stay, with their quotes and the mark of the chat. The marks under the messages go with the messages |
| You delete the chat | are erased with it, by Parlo, **which does not mention them** |
| You unlink or remove the account | are erased with it, by Parlo, which does not mention them |
| A chat that had a privacy id gets its number | move along. If the number had notes too, all of them are kept |
| The phone locks the chat | are not shown, not found by a search and not counted anywhere. A search that is on screen at that moment keeps them until your next click. They are back when it is unlocked. Parlo has a switch to include locked chats |
| A message is deleted, by you or for everyone | the note stays, and so does its quote: you copied it into your notes. Remove the note to be rid of it |
| You remove the plugin | Parlo asks whether to delete what it kept |

A photo that can be seen only once is never quoted.

Closing the dialog, also with Escape or a click beside it, drops what you typed and did not save.

A chat takes 200 notes, or 30 KB of them if that comes first; a note takes 2,000 characters. The field takes no more than that, and a longer text you paste is cut there. When the chat has no more room the plugin says so, and what you typed stays in the field.

When the notes of a chat cannot be read, the dialog says why, and nothing is written over them. A search leaves them out and says how many chats have such notes. There are two cases:

- **Parlo does not give them now.** Opening Parlo again may help.
- **They are damaged.** Opening Parlo again will not help, nor will clearing the chat, and the chat takes no new notes. There are two ways out, and both erase the damaged notes: delete the chat, or remove the plugin and have Parlo delete what it kept, which erases the notes of every chat. The plugin itself erases nothing. If only the notes the chat had under a privacy id are damaged, the others work as always, with a warning above them.

## How they are kept

This is the part to read if you write a plugin whose data has to survive a clear.

Parlo erases the records of a chat when it is cleared, and keeps its settings (S8 of `docs/PLUGINS.md`). So the notes of a chat are one hidden setting of that chat. Parlo then does all of the table above without the plugin running, also for a chat that is locked.

- **Why not records of the account, with the chat in their key?** They stay when the chat is deleted, for ever. The plugin could not clean up: Parlo gives the same answer for a chat that is gone and for one that is locked.
- **Two settings.** When a privacy id becomes a number, Parlo keeps the newer of two values of the same setting. Notes made under a privacy id are therefore in a setting of their own, `notes-lid`, and are joined with the others when the plugin next reads them.
- **The limit** comes from the same place. Parlo takes 64 KiB in one call, and two full chats that become one have to fit.
- **The record `badge`** lists the chats that have notes, for the search. It is the one record that outlives a clear, as long as the chat has its mark. It is `false` while the first note is being written and `true` after. So `true` with no notes means that Parlo could not read them, and the plugin then leaves everything as it is.

## Not done yet

[#216](https://github.com/drecchia/parlo/issues/216) asks for more than Parlo offers a plugin today:

- **A panel beside the chat, and a page.** Neither exists yet (phase 5b), so there is a dialog. In it, the notes of other chats can be read, and edited only from their own chat.
- **A mark in the chat list itself.** Parlo draws a plugin's mark at the top of an open chat, and in the list only as words under the pointer.
- **A click on a note that opens its message.** No call opens a message.
- **A warning before the notes go with a deleted chat or account.** Parlo tells a plugin nothing before it deletes one.
- **Export to a file.** It needs access to folders of yours, which is a lot to ask for; the clipboard does without. The copied text has no dates: Parlo writes dates in your language and time zone only in what it draws.
- **Sharing notes with other plugins.** No other plugin can read them.

## Working on it

`src/notes.rs` decides, `src/view.rs` draws and `src/lib.rs` makes Parlo's calls. In this folder, `cargo test`; then, from the root of the repository:

```
python plugins/sdk/scripts/package.py plugins/chat-notes
parlo plugin test target/plugins/packages/parlo.chat-notes
```

No story can delete a chat or turn a privacy id into a number. `tests/merged.toml` begins where the second one ends, with both settings filled.
