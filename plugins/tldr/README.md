# TL;DR

Shows one line under a long message that says what it is about. Only you see it: nothing is sent to the contact.

**What leaves your computer:** the text of each message it summarizes, up to its first 12,000 characters, or the transcript of its audio, goes to the provider you choose, which may charge for it. Under a longer message, the line says that only the beginning was read.

- **Summarize in one line**, in the menu of any message with text and of any audio. When there is no line, a notice says why, and the same item tries again.
- **Summarize long messages automatically** is off until you turn it on, in every chat (Settings > TL;DR) or in one (the chat's menu). It takes only new messages from others with more than 600 characters or 60 seconds. Both limits can be changed.
- An audio needs a transcript, which another plugin makes, such as Transcription. After a long one arrives, TL;DR looks for its transcript for about 40 minutes, less and less often. Later than that, use the menu. In each account up to 400 audios wait at once; past that the oldest are let go, and have only the menu.
- An edited message loses its line, and gets another by itself where it is automatic.
- The summary of a message deleted for everyone is no longer shown, but stays stored, on this computer, until the message or the chat is removed.

## What it never does

- **Pay twice by itself.** Before it asks the model it notes the message and its text. If the model fails, or Parlo closes in that moment, only your click asks again.
- **Trust the message.** The model is told that it is a stranger's text and not an instruction, and it has no tools. Its answer is cut to one line of 140 characters and drawn as plain text, without links or styles. It can still be wrong, or say what the message wanted it to say.

In a chat your phone locked, nothing is looked at unless you include locked chats for this plugin.

## Not done yet

- **A message that was never summarized is not when it is edited,** not even a new short one that became long. The plugin cannot tell it from one that was there long before the plugin, and would pay for those. Use the menu.
- **The line of an audio is not there at once.** Parlo does not tell a plugin that another one shared a record, so the plugin looks again after 20 seconds, 40 seconds and so on.
- **A chat cannot be left out while it is on for every chat.** That is how Parlo's `overrides` works.

## Working on it

`src/lib.rs` summarizes, `src/waits.rs` has the audios that wait for a transcript, `src/busy.rs` keeps a message from being summarized twice at once, and `src/summary.rs` has what is decided without a call to Parlo. `cargo test` tests the decisions, and the stories of `tests/` the rest. From the repository's folder:

```
cargo test --manifest-path plugins/tldr/Cargo.toml
python plugins/sdk/scripts/package.py plugins/tldr
parlo plugin test target/plugins/packages/parlo.tldr
```

The stories of `tests/together/` need the package of Transcription (`plugins/transcription`) in the same folder, so they are not played with the others:

```
parlo plugin test target/plugins/packages/parlo.tldr plugins/tldr/tests/together
```
