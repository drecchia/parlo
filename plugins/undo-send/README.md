# Undo send

Holds each message you send for a few seconds. The contact sees nothing until the time ends, so there is no "This message was deleted" when you change your mind.

It is off until you turn it on, in every chat (Settings > Plugins) or in one (Contact info or Group info). The time is 5 seconds, and can be from 3 to 30. Nothing leaves your computer because of this plugin, and it stores nothing.

## What you see

After you press Enter, the message is on a card above the message box: "Sending in 5 s", with the time going down.

- **Delete** drops it. It always stops the message.
- **Edit** gives the text back to the message box, **which has to be empty**. If you are already writing the next message, Parlo says "Empty the message box first.", the time goes on and the message leaves. Use **Delete** then. Both are Parlo's own buttons.
- **Send now** sends it without waiting for the rest.
- With no click it leaves, once, when the time ends.

Messages in a row wait together, each for its own time, and leave in the order you wrote them. **Send now** on the last one does not pass the ones before it. You can go on writing: the card never takes the focus.

Texts, edits of a sent message and files, with their captions, are held. **Voice messages, stickers, GIFs, locations, contacts, polls, reactions, status posts and forwards are not**: Parlo asks plugins about none of them, so they leave at once, and can pass a text that waits.

**What agents and other plugins send does not wait either**, whether you confirmed it or not. It only keeps its place in line: in a chat where a message of yours is waiting, it leaves after that one, and with eight of yours waiting, in any chats, it leaves when one of them ends. The exception is when Parlo cannot ask this plugin, in a locked chat or after it failed: then those sends stop too, as yours do.

## When something goes wrong

The message waits for you. It is never sent before its time, and nothing is sent later by itself.

- **Parlo closes during the wait.** The message is not sent, and only its card in that chat says so: look there when you open Parlo again. The card has the text, with Parlo's own **Send**, **Edit** and **Delete**. **Send** holds the message once more, for the whole time.
- **The plugin fails.** It starts again, and so does the whole time. After a second failure the card says "Undo send could not check this." and the message leaves only if you send it. After three failures in ten minutes Parlo stops asking the plugin, and every message it would hold stops on its card until you press **Resume** on the plugin's page, or Parlo starts again.
- **The computer sleeps during the wait.** After a short sleep the time goes on where it was. After a longer one the message may stop on its card instead, and waits for you.
- **A chat your phone locked.** The plugin cannot see it, so there is no countdown: each message stops on its card until you tick **Send unchecked** and press **Send**. While the switch for every chat is on, turning it off for that one chat changes nothing. Turn on **Include locked chats** for the plugin to have the countdown there too, or hold only in the chats you choose.

## With other plugins

- **Those that change the text**, such as Translation and Typo fix, come first. The time starts when they are done and you accepted what they propose, on the text that will leave.
- **Tone guard** looks at the message during the same seconds, since Parlo asks all checks at once. If it takes longer, the message waits for it. If it refuses, its part of the card says why at once, the message stops when the time ends, and what you then send leaves without a second wait, unless you took minutes to decide.

## Not done yet

- **The message is not in the chat while it waits**, but on the card above the message box. That card is where Parlo keeps every send that did not leave.
- **The time does not start after Tone guard.** It runs beside it, because Parlo has no check that comes after the others.
- **The countdown goes on after Tone guard refused.** The message does not leave, but the card says that it was blocked only when the time ends, or after **Send now**: Parlo decides when every check answered, and tells none of them what another one said.
- **The card says "Being checked…"** above the countdown. Those are Parlo's words, and a plugin cannot change them.

## How it works

`src/lib.rs` is the whole plugin. Before a message leaves, Parlo asks each `guard` whether it has something against it, and shows its card meanwhile. This one has nothing against any message; it only answers late.

It is a `guard` and not a `transform` because a transform comes before the others: its seconds would be over before Tone guard began, and the message could still stop after you stopped looking. The price is that `outbox.resolve`, which lets a send go on, is only for a transform. So **Send now** ends the wait from inside: the click is another delivery of the same instance, and wakes the one that waits.

`on-error = "park"` is why a failure leaves the message with you. After a failure Parlo asks again about one message at a time, so several that were waiting then wait one after the other. Those that do not fit in the `timeout` of 120 seconds stay on their cards.

Parlo asks a guard about the sends of other plugins too, and says so in `sender` (`option:hook.sender@1`): those pass at once. An older Parlo does not say who sends. The plugin then holds them like yours, without a countdown, because the other choice, holding nothing, would send what you counted on being able to stop.

The countdown is drawn once a second for each message that waits. Parlo asks about eight at a time: after eight in a row, the next ones begin their time when the first ones end.

```
cargo test --manifest-path plugins/undo-send/Cargo.toml
python plugins/sdk/scripts/package.py plugins/undo-send
parlo plugin test target/plugins/packages/parlo.undo-send
```

The stories in `tests/together/` need the packages of Tone guard, Cross-account forward and HTTP API in the same folder, so they are played by name. In the last two the other plugin is the one that sends:

```
parlo plugin test target/plugins/packages/parlo.undo-send plugins/undo-send/tests/together
parlo plugin test target/plugins/packages/parlo.cross-account-forward plugins/undo-send/tests/together/cross-account-forward
parlo plugin test target/plugins/packages/parlo.http-api plugins/undo-send/tests/together/http-api
```
