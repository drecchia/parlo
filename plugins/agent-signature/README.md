# Signature

When several people answer from one number, the contact does not know who is talking. This plugin puts the name on the first line of what you send, in bold, with your text below:

> **Ana:**
> Hello, how can I help?

**Your contacts see that name.** The plugin is off until you turn it on, in every chat (Settings > Signature) or in one (the chat's menu). Nothing else leaves your computer because of it.

## Using it

1. In Settings, add who answers: a name, and a sector if you want one.
2. Turn on **Show who is answering**, in Settings or in the menu of a chat.
3. Above the message box you see who is answering, as the contact will read it. With more than one person, **Someone else** changes it, for all chats of this computer. Until one is picked, messages go without a name. So they do when the one who was picked leaves the list or has no name any more: nobody takes their place by themselves.

| Setting | |
|---|---|
| Format | `*{name}:*` at first. Write your own, such as `*{name} - {sector}:*`. With `{sector}` in it, someone without a sector is shown as `*{name}:*` |
| When to show it | In the first message of a chat, and again when the line changes or after 4 hours without a message of yours there; or in every message |
| Also in files without a caption | Off. On, the name becomes the caption |

**Next message without the name**, above the message box, leaves it out of the next one you send in that chat from this computer. That message spends it, whatever becomes of it: if it comes back to the message box, or you delete it while it is held, press the button again. A message from your phone does not spend it.

## Put it last

Settings > Plugins has the **Order of changes**. Move Signature to the end of it. Each plugin gets the text as the one above left it, so Translation or Typo fix below Signature would also work on the name.

Until you move one, Parlo goes by the plugins' ids, which puts Signature **first**. A plugin cannot ask for a place. When another one changed the line with the name, Signature tells you after the message left.

Being last does not change whose name it is. A translation takes seconds, and its preview may wait for you much longer; the message still has the name of who was answering when Send was pressed, and **Next message without the name** counts only for messages sent after you press it.

## What it does in less common cases

- **In doubt, the name is there.** A name twice does no harm; a missing one makes your message look like someone else's. A message goes without it only when the last name in the chat is the same one, nobody else was picked since, and no message of someone else or of another plugin is on its way. One that is held, deleted, uploading or still being checked does not count as having shown it.
- **A file with a caption always has the name.** It arrives only after its upload, and texts may pass it on the way.
- **Sent very fast, the name repeats.** Messages sent before the first one left each have it: pasted one right after the other, or while Translation or a check still looks at the first. Nothing waits for anything, so no message is late because of this plugin.
- **The name is that of who was answering when you pressed Send**, as the line above the message box said then. That holds for the name, the sector and the format, also when you change them on the list before the message leaves. After you pick another name, wait for that line to change before you send.
- **Only what you write is signed.** What other plugins send, and forwards, get no name and do not use up **Next message without the name**. Your next message after one has the name again, since an agent may have written under its own.
- **An older Parlo** does not tell plugins who wrote a message, nor when. There nothing is signed, and the line above the message box says so: a wrong name would be worse than none.
- **Late messages from your phone.** When one with another name arrives after newer messages, nobody can tell which name the contact reads last, so your next message has one.
- **Held without a name.** A message that needed no name when you sent it gets none if you let it go later, after someone else answered. Look at the card before you send it.
- **A name typed by hand** on the first line, with or without the bold, is not doubled, and counts as shown, also from the phone. That holds for the name of anyone on the list. In a format with nothing but the name, such as `*{name}*`, it has to be written just as the plugin does, or "bia" to a client called Bia would be a signature.
- **Edits** are not touched. The text you edit has the name in it already, and keeps it unless you take it out.
- **Mentions and formatting** of your text stay as they are, since it begins on a line of its own.
- **Signs in a name** that would break the bold, `*`, `~`, `` ` `` and `_` at the edge of a word, are left out, and so are signs nobody sees and those that turn the direction of the line. Line breaks become spaces.
- **Several files at once** have one caption, on the first file, and so one name.
- **Messages from your phone** have no name unless you type it. They count as messages of yours for the 4 hours, from when they were written.
- **If the plugin fails**, the message goes without the name, and Parlo says so above the message box.
- Voice messages, stickers, GIFs, polls, reactions, forwarded messages, channels and chats your phone locked get no name.

## Not done yet

Against what [#219](https://github.com/drecchia/parlo/issues/219) asks:

- **By label.** Parlo does not tell plugins the labels of a chat.
- **The name of Parlo's own operator.** Parlo has no such person yet. When it does, this list should give way to it.
- **The name of an agent that answers by itself** (#173). Parlo has no such plugin yet, and this one looks only at what you send.
- **The whole message before it leaves.** A plugin cannot read what you type. The line with the name is shown above the message box instead.
- **Last by itself.** See "Put it last". Edits have the same trouble in every order: Translation gets the whole text, the name included.

## Working on it

`src/line.rs` has the decisions, with their tests; `src/lib.rs` has the calls to Parlo and lists the records. From the repository's folder:

```
cargo test --manifest-path plugins/agent-signature/Cargo.toml
python plugins/sdk/scripts/package.py plugins/agent-signature
parlo plugin test target/plugins/packages/parlo.agent-signature
```

The stories of `tests/together/` need two other packages in the same folder, so they are not played with the others: Translation's, and that of `check/`, a small plugin that only holds or delays texts for them, or sends one, and is not part of this one.

```
python plugins/sdk/scripts/package.py plugins/agent-signature/check
parlo plugin test target/plugins/packages/parlo.agent-signature plugins/agent-signature/tests/together
```

`tests/older/` is for a Parlo that does not tell who wrote a message, and fails in any other.

A story cannot send a file, a mention or a message from another day on the phone, nor change the order of the plugins. `cargo test` covers what this plugin decides about all but the last.
