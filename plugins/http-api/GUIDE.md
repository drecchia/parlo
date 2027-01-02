# HTTP API (draft)

*Draft. It takes the place of `docs/HTTP_API.md` once the HTTP API ships as a plugin.*

Parlo can take messages from other programs. A script, a cron job or a local service sends an HTTP request, and Parlo queues the message and sends it through a linked WhatsApp account: text, a photo, a video, an audio file or a voice message.

It is a plugin, off until you allow it. It listens on `127.0.0.1`, so only programs on this computer reach it, and it needs a token for everything except the health check and the API description.

- [Risk](#risk)
- [What changed for programs that used it before](#what-changed-for-programs-that-used-it-before)
- [Turning it on](#turning-it-on)
- [Sending a message](#sending-a-message)
- [Following and cancelling](#following-and-cancelling)
- [Pace, retries and restarts](#pace-retries-and-restarts)
- [Limits and errors](#limits-and-errors)
- [Security](#security)

## Risk

WhatsApp bans accounts it believes are automated. Sending messages from a program, even slowly, can get the number banned, and a ban can be permanent. Use the API only with a number you accept losing, and only to send messages people expect from you. Pacing lowers the rate. It does not prevent a ban.

## What changed for programs that used it before

Routes, methods, status codes, field names and error codes are the same. The token, the address and the port come along when you allow the plugin, and so do the messages that waited: they go on, each once, under the same id and `idempotency_key`. Before you allow the plugin, Parlo says how many wait, and you can choose not to send them: they then say `cancelled`. A message that was tried and may have left, or that waited for more than 7 days, is not sent again: it says `failed` with `outcome_unknown`.

What a program may notice:

| Before | Now |
|---|---|
| After WhatsApp refused a send for its rate, it was tried again up to five times | The queue of that account stops until **you** start it again in Parlo. Its messages stay `queued`, with `pacing.blocked_by: "rate_refused"` and no `retry_at` |
| The 202 for a blocked contact said `queued`, and the next look `failed` | The 202 already says `failed`, `rejected`. A 202 means that the message was taken down, not that it will go: read `state` |
| A JSON body could have up to 100 MiB | At most 4 MiB, else 400. The longest text fits many times over. A form may still have 100 MiB |
| The queue limit could be any number | 1 to 1000 messages per account, in Settings |
| A number nobody wrote to yet was sent to at once | WhatsApp is asked first whether it exists. If not, `failed`, `rejected`: "This number is not on WhatsApp." A locked chat answers the same |
| Nothing looked at the messages | The checks you turned on, such as the tone guard, do. One they stop is `failed`, `rejected`: "Held by a check in Parlo." |
| Clearing a chat left its queue alone | Its messages that did not leave are `cancelled` |
| | New values of `pacing.blocked_by`: `rate_refused`, `paused`, `plugin_cap`, `cold_chats`. New field `pacing.unpaced`, only when true |
| | New answers: 403 `forbidden` for a web page or a wrong `Host`; 503 `account_unavailable` while Parlo has an app lock, unless you allow it |

One more case is rare. If Parlo closes in the very moment a message is handed to its queue, and is not opened again for more than 7 days, Parlo can no longer tell whether that message went. It then says `outcome_unknown` instead of sending it a second time.

## Turning it on

1. Open **Settings > Plugins**, find **HTTP API**, read what it asks for and press **Allow and turn on**.
2. It answers from then on. Its page has:
   - **Address**: `127.0.0.1` keeps it on this computer. `0.0.0.0` opens it to your network, over plain HTTP; read [Security](#security) first. IPv6 works too (`::1`).
   - **Port**: 8765 unless another program uses it.
   - **Copy token** and **New token**. A new one ends the old one at once.
   - **Also while an app lock is set**: without it, programs get no answer as long as Parlo has an app lock, open or not.
3. **Messages waiting per account** is the queue limit, 500 unless you change it.

Parlo has to be open. Turning the plugin off closes the address and cancels what waits.

Before 0.0.3 the address had a switch of its own. Who had it off finds the plugin off after the update, since there is nothing else it does. What waited then is kept, and goes on once you turn the plugin on.

The examples use these variables. On Windows, run them in Git Bash or WSL.

```sh
API=http://127.0.0.1:8765
TOKEN=paste-the-copied-token-here
```

`GET /v1/health` and `GET /swagger.json` need no token:

```sh
curl -sS "$API/v1/health"
# {"status":"ok","version":"0.24.0"}
```

`/swagger.json` describes every route, field and answer (OpenAPI 3.0.3). Open it with **File > Import URL** in [editor.swagger.io](https://editor.swagger.io). **Try it out** does not work from there, by design: no web page can call the other routes.

## Sending a message

`POST /v1/messages` queues one message and answers `202` at once, with the job and its address in `Location`. The message leaves later.

`to` is a phone number with its country code, 7 to 15 digits, like `+5511999990000`, or a WhatsApp id (`...@s.whatsapp.net`, `...@lid`, `...@g.us` for a group). With several accounts linked, name one in `account`; `GET /v1/queue` lists them.

A text, as JSON:

```sh
curl -sS "$API/v1/messages" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"to": "+5511999990000", "text": "Your order has shipped.", "idempotency_key": "order-1234-shipped"}'
```

Anything with a file, as a form:

```sh
curl -sS "$API/v1/messages" \
  -H "Authorization: Bearer $TOKEN" \
  -F to=+5511999990000 \
  -F type=image \
  -F caption="The new menu" \
  -F idempotency_key=menu-may \
  -F file=@menu.jpg
```

| `type` | Takes | Files |
|---|---|---|
| `text` (default) | `text` | none |
| `image` | `file`, `caption?` | JPEG, PNG, WebP, BMP, TIFF |
| `video` | `file`, `caption?` | MP4 |
| `audio` | `file` | MP3, MP4/M4A, AAC, AMR, OGG |
| `voice` | `file` | OGG/Opus, shown as a voice message |

The file type comes from the part's `Content-Type`, or from the file name when there is none or it is `application/octet-stream`. Unknown fields are refused.

### Ask again safely: `idempotency_key`

Send a key of your choice, up to 200 bytes, one for each message you mean to send. When an answer does not come, because the connection broke or Parlo closed, send the same request again with the same key: you get the message it made the first time, and nothing is sent twice. Without a key, asking again makes another message. A key is known until 7 days after its message ended, and belongs to one account.

## Following and cancelling

```sh
curl -sS "$API/v1/messages/$ID" -H "Authorization: Bearer $TOKEN"            # how it stands
curl -sS -X DELETE "$API/v1/messages/$ID" -H "Authorization: Bearer $TOKEN"  # cancel it
curl -sS "$API/v1/queue" -H "Authorization: Bearer $TOKEN"                   # every account's queue
```

| `state` | Meaning |
|---|---|
| `queued` | It waits: its turn, its preparation, a limit, the connection, another try, or you. It can be cancelled |
| `sending` | Handed to WhatsApp. It cannot be cancelled any more |
| `sent` | WhatsApp accepted it |
| `failed` | `failure` says which kind, `error` says it in words |
| `cancelled` | Cancelled before it left, by a program or in Parlo |

| `failure` | Meaning | What to do |
|---|---|---|
| `rejected` | Refused for good: a blocked contact, a number that is not on WhatsApp, a check in Parlo | Asking again does not help |
| `retries_exhausted` | Every try met a passing failure. It did not leave | Send it again, with a new key |
| `outcome_unknown` | It may have left. Parlo never sends it again by itself | Look at the chat first |

`DELETE` answers 200 when it was cancelled, and 409 with the job when it was too late. Messages that ended can be looked up for 7 days, then they answer 404. Add `?account=1` to look in one account only.

## Pace, retries and restarts

Each account sends one message at a time, oldest first, while it is connected. The limits are in **Settings > Plugins**, under **The pace of what plugins send**: unless you change them, 3 messages a minute, 30 an hour, 200 a day, at least 15 seconds apart, and nothing from 22:00 to 08:00. Each message also takes the time a person would need to read, think and type. The first message to somebody who never had one waits two minutes more. `pacing` in the job says what it waits for and, as an estimate in `send_at`, until when.

**Control the pace**, on the plugin's page, switches all that off for these messages, at your own risk. It turns itself on again when WhatsApp refuses a send for its rate.

**When WhatsApp refuses a send for its rate**, Parlo stops that account's queue and tells you. Nothing is tried by itself, for hours or for days: wait, lower the limits, and press **Start sending again** in Parlo. A program sees `queued` and `rate_refused` meanwhile, and should go on waiting or tell somebody. It should not queue the same message again under another key.

Other passing failures, such as a lost connection before the message left, are tried again by themselves with growing waits, as the same WhatsApp message.

The queue survives a restart of Parlo, and goes on when the account connects. A message that was on its way when Parlo was closed is never sent again by itself: it becomes `sent` if the chat shows that it left, else `outcome_unknown`.

## Limits and errors

| Limit | Value |
|---|---|
| A form; a JSON body | 100 MiB; 4 MiB |
| `text` or `caption`; `idempotency_key` | 65,536 bytes; 200 bytes |
| Files in one message | 1 |
| Messages waiting for each account | 500, or what you set, up to 1000 |
| Files waiting for each account | 1 GiB together |
| Uploads read at once | 4; more wait |

Errors look like this. `message` is for people; match `code`.

```json
{"error": {"code": "queue_full", "message": "This account already has 500 messages waiting."}}
```

| Status | `code` | When |
|---|---|---|
| 400 | `invalid_request` | The request breaks a rule above, or `account` is missing with several linked |
| 401 | `unauthorized` | The token is missing or wrong |
| 403 | `forbidden` | The request came from a web page, or names another host |
| 404 | `unknown_account`, `not_found` | No such account; no such message or route |
| 405 | `method_not_allowed` | The route does not take that method |
| 409 | none, the body is the job | Too late to cancel |
| 413 | `too_large` | Over 100 MiB |
| 415 | `unsupported_media_type` | Neither JSON nor a form |
| 429 | `queue_full`, `uploads_full` | Too much waits; try again later |
| 500 | `storage` | Parlo could not store or read it |
| 503 | `account_unavailable` | Parlo is closing, has an app lock, or the account does not answer. Try again, with the same key |

## Security

- **Any program with the token can send as you.** Keep it out of shell history, logs and shared scripts. It is kept in the system's keyring, and Parlo never writes it to its log, nor message texts or numbers.
- **Plain HTTP.** On this computer nothing leaves it. On any other address the token, the texts and the files cross the network unencrypted. Keep `127.0.0.1`, and let another machine in through an SSH tunnel, a VPN or a TLS reverse proxy on this computer:

  ```sh
  ssh -N -L 8765:127.0.0.1:8765 user@parlo-computer
  ```

- **Uploads only.** Parlo never fetches an address for a program.
- **No web pages.** Only `/swagger.json`, which holds no data, can be read by one.
- Chats locked on the phone are never reached, and a program is not told that they exist.
