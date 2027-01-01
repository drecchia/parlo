# Service status

A client writes that the system is slow. Before you answer, a line above the message box says whether it is: "API: down since 14:02".

The plugin asks the addresses of your services every few minutes, from this computer, and shows how each one is in the chats you pick. Only you see it, and it never sends a message.

## Using it

1. In Settings, turn on **Check my services** and add a service: a name, its address, and what counts as healthy.
2. In the menu of a chat, under **Services of this chat**, tick those this client uses.

| A service is healthy when | What is looked at |
|---|---|
| The status code is right | `200`, `200, 204`, `200-299` or `2xx` |
| The answer has a text | the text, as it is written |
| A JSON field has a value | a path such as `data.items.0.status`; without a value, the field only has to be there and not be `null` |
| Statuspage says so | `https://<page>/api/v2/status.json`: `minor` and maintenance are slow, `major` and `critical` down |
| Uptime Kuma says so | `https://<server>/api/status-page/heartbeat/<page>`: the worst monitor of that page |

All of them also need the status code, and are slow when the answer takes longer than you allow.

The band has:

- **Details**: each service of this chat, since when and why, its last 24 hours, and **Check now**.
- **Tell the client**, while something is slow or down: puts a text in the message box, after what you have typed there. You can write your own in Settings, with `{service}` and `{duration}`. Nothing is sent. Your client reads the name of the service, so one without a name is not told of. A second click replaces the text, unless you have typed something too: Parlo does not tell a plugin what is in the box, so then the text comes once more.
- When the service is back, a notice and a line in the chats where you used that button, with the text for the good news. The notice comes once. The line goes when you use or dismiss it, or a day after the service came back.

Settings show the state of every service too, to try what you typed.

## When it says what

- **One failed check changes nothing.** It asks again after half a minute. Two wrong answers in a row are down, since the first of them. Being well again also takes two.
- **No data is not down.** While Parlo has no connection to WhatsApp, a service that does not answer has no data. So has one that nobody asked for a while, with Parlo closed or the computer asleep. The band says when the last check was.
- **No answer at all takes longer.** Parlo can take up to two minutes to notice that its own connection is dead. So a service that gives no answer has no data at first, and is down after three checks in a row and two and a half minutes, while Parlo is connected. Time asleep does not count. That another service answers does not make it faster: it may be on your own network, and the plugin cannot know. When none answers, it says "check your own network".
- **Your client reads only what is known.** A change counts as seen when the check before it was at most 8 minutes earlier. If nobody saw the beginning, the text says "at least 2 h"; if nobody saw the end, "at most 10 h". If neither was seen, or the clock of the computer was set back meanwhile, it gives no length, and `{duration}` in a text of yours becomes "an unknown time". So with more than 8 minutes between checks no length is exact. A problem that was there before and after a time without checks counts as one.
- **A clock that is set back** starts the history again. The plugin notices at the latest when you use one of its buttons. Until then Parlo waits for the old time, so press **Check now** after such a change. One that is set forward looks like a time without checks, and is counted in what it says.
- **Polite.** One `GET` for each service every 2 minutes, which you can set from 1 to 60, and never two rounds at once. After a night there is one round, not one for each that was missed. A server that answers 429 is left alone for 15 minutes.

## What it keeps and what it may do

- It sends requests only to the addresses in your list, also on your local network. Parlo makes them: the plugin gets to know whether there is an address, never which one. Nothing is logged, and of an answer only why it was not healthy is kept, as a status code or one of the plugin's own sentences.
- It keeps the last 24 hours of each service, 40 changes at most, and in a chat that it has a band, which problem you told it about, and the last text it put in the message box for that. This goes with the line, or when you untick the service.
- `net:http` with `lan`, for the checks; `composer:edit`, for the text. Its places in the interface also imply that it may read messages, by Parlo's rules. It reads none: it asks Parlo for the state of your accounts, to know whether there is a connection, and for nothing else of theirs.
- A locked chat has no band.

## What is left out of the ticket

[#274](https://github.com/drecchia/parlo/issues/274) asks for more than Parlo offers a plugin today:

| Asked for | Instead | Missing in Parlo |
|---|---|---|
| A sign at the top of the chat | a band above the message box | a place for a plugin's band under the chat's header |
| Which services a client uses, by label | ticked in each chat | labels |
| A page with all services | the section in Settings, and the details of a chat | pages of a plugin |
| Less often with Parlo in the background | the same interval always | a way to know that Parlo is in the background |
| A header with a key, for an address that needs one | a key in the address works, and stays secret | secrets in the headers of a request |
| "down for 6 minutes" in the band | "since 14:02", which stays true between checks; the details have the duration | |
| A reaction to a client who writes while a service is down | the band is red for as long as it is down, whoever writes, so the plugin does not have to hear of messages | |
| Ready adapters for any monitor | Statuspage and Uptime Kuma, and any JSON field | |

Also good to know:

- Checks stop while Parlo is closed.
- A redirect is an answer, not followed: type the address it leads to, or its status code.
- The first 256 KB of an answer are looked at. That is some 30 monitors on a page of Uptime Kuma.
- Parlo takes the address out of what a service answers, so a service whose expected text or value is a part of its address always shows as down. Look for another text.
- For the status code alone, the page itself is not downloaded. The time of a check includes finding the server and making the connection.
- Any change to a service starts its history again, but for a new name. Parlo says that a service changed, not what: a name that is changed and put back counts as a change too.

## Working on it

`core/` decides and has the tests; `component/` makes Parlo's calls. From this folder, `cargo test`; then, from the root of the repository:

```
python plugins/sdk/scripts/package.py plugins/status-check
parlo plugin test target/plugins/packages/parlo.status-check
```

No story can make an answer slow, or give one service an answer and another none. Those are only in the tests of `core/`.
