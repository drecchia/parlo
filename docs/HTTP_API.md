# Local HTTP API

ZapFast can take messages from other programs. A script, a cron job or a
local service sends an HTTP request, and ZapFast queues the message and sends
it through a linked WhatsApp account: text, a photo, a video, an audio file
or a voice message.

The API is off by default. It listens on `127.0.0.1` by default, so only
programs on the same computer can reach it, and it needs a token for
everything except the health check and the API description.

## Risk

WhatsApp bans accounts it believes are automated. Sending messages from a
program, even slowly, can get the number banned, and a ban can be permanent.
Use the API only with a number you accept losing, and only to send messages
people expect from you.

## Pacing

Each account sends one message at a time, oldest first, paced: every
message waits for a preparation time modelled from its content (reading,
thinking, typing, correcting, picking a file), then for limits per account
and per chat, rolling quotas per minute, hour and day, and the account's
rest: a quiet window at night, and a daily sleep, meal breaks and short
breaks drawn once per account. Nothing prepares and nothing is sent while the
account rests. With the defaults an account sends at most 3 messages a
minute, 30 an hour and 200 a day, nothing from 22:00 to 08:00 (nor during
its breaks, or a night's sleep that runs later), and never two within 15
seconds. [HTTP_API_PACING.md](HTTP_API_PACING.md) describes the model, the
`pacing` field of a job's status and the settings. Pacing does not make
automated use safe: see Risk above.

## Turning it on

Open **Settings > HTTP API**:

- **HTTP API**: the switch. While it is off, nothing listens.
- **Address**: the IP address to listen on. `127.0.0.1` by default, which
  only this computer can reach. `0.0.0.0` listens on every network interface,
  a LAN IP on that one only, and IPv6 works too (`::1`). Read
  [Plain HTTP](#plain-http) before you change it. When the address is not
  loopback, the row shows that warning.
- **Port**: `8765` by default. Change it if another program uses that port.
- **Status**: whether the server is listening. An address that is not an IP
  address, or an address or port that cannot be used, shows
  "Could not start: ..." with the reason.
- **Copy token**: copies the token your programs must send.
- **New token**: replaces the token. The old one stops working at once.

Changing the address or the port moves the server at once. In
`settings.json` they are `http_api_address` (a string) and `http_api_port`.

The queue limit (500 messages per account by default) has no control on the
page. Set `http_api_queue_limit` in `settings.json` to change it.

The examples below use these shell variables:

```sh
API=http://127.0.0.1:8765
TOKEN=paste-the-copied-token-here
```

On Windows, run them in Git Bash or WSL, or call `curl.exe` from PowerShell
with the same arguments. If you changed the address or port, change `API` to
match. An IPv6 address goes in brackets: `http://[::1]:8765`.

## Security

- **127.0.0.1 by default.** Out of the box the server listens on loopback
  only, so it is not reachable from the network. The Address setting can
  change that; see [Plain HTTP](#plain-http).
- **Bearer token.** Every route except `GET /v1/health` and
  `GET /swagger.json` needs `Authorization: Bearer <token>`. The token is 64
  hex characters, made at random the first time the API starts, and kept in
  the OS keyring (service `rocks.zapfast.ZapFast`, user `http-api-token`),
  not in a file. A wrong or missing token answers `401`.
- **Any local program with the token can send as you.** Keep it out of shell
  history, logs and shared scripts. Use **New token** if it leaks.
- **Uploads only.** Files arrive in the request body. The API never fetches a
  URL, so it cannot be used to make ZapFast download anything.
- **No browser access.** The `/v1` routes send no CORS headers, so a web page
  cannot call them. Only `/swagger.json`, which holds no data, allows any
  origin.
- ZapFast does not log message text, phone numbers, chat ids or the token.

### Plain HTTP

The API speaks plain HTTP, without TLS. On loopback (`127.0.0.1` or `::1`)
that is fine, because nothing leaves the computer. On any other address:

- the bearer token, message text and uploaded files cross the network in
  the clear, where anyone who can watch the traffic can read them, and the
  token then lets them send as you;
- anyone on that network who can reach the port can try tokens.

Keep the address at `127.0.0.1` when you can. When another machine must
reach the API, use a TLS reverse proxy on this computer in front of
`127.0.0.1`, an SSH tunnel, or a VPN. For example, an SSH tunnel from the
other machine:

```sh
ssh -N -L 8765:127.0.0.1:8765 user@zapfast-computer
```

then call `http://127.0.0.1:8765` there.

## Accounts

Every account is named by its id, as `GET /v1/queue` lists it (`"1"`, `"2"`,
and so on). With one linked account you can leave `account` out. With
several, `POST /v1/messages` needs it, and the other routes search every
account unless you name one with `?account=`.

## Sending a message

`POST /v1/messages` queues one message and answers `202 Accepted` at once,
with a `Location: /v1/messages/{id}` header and the job. The message is sent
later; follow the job to see when.

`to` is a WhatsApp JID (`...@s.whatsapp.net`, `...@lid` or `...@g.us` for a
group) or a phone number in E.164 form: `+`, then the country code and number,
7 to 15 digits, like `+5511999990000`.

### Text, as JSON

```sh
curl -sS "$API/v1/messages" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"to": "+5511999990000", "text": "Your order has shipped.", "idempotency_key": "order-1234-shipped"}'
```

```json
{
  "account": "1",
  "id": "3f2a9c1e5b7d40a8b6c2e9f1a0d4c7b3",
  "to": "5511999990000@s.whatsapp.net",
  "type": "text",
  "state": "queued",
  "attempts": 0,
  "message_id": null,
  "error": null,
  "failure": null,
  "created_at": 1795000000000,
  "updated_at": 1795000000000,
  "retry_at": null,
  "pacing": {"phase": "waiting_turn", "blocked_by": null, "send_at": null, "rest": null, "prep_started_at": null, "prepared_at": null, "read_source": null, "read_words": null, "read_messages": null, "capped": null, "no_history": null, "components_ms": null}
}
```

JSON fields: `to` (required), `text` (required, not blank), `account`,
`type` (only `"text"` here; it is the default) and `idempotency_key`. Unknown
fields are refused with `400`. JSON cannot carry a file: use multipart for
anything else.

### Photo with a caption

```sh
curl -sS "$API/v1/messages" \
  -H "Authorization: Bearer $TOKEN" \
  -F to=+5511999990000 \
  -F type=image \
  -F caption="The new menu" \
  -F file=@menu.jpg
```

### Voice message

A voice message (shown as a push-to-talk recording) must be an OGG/Opus file:

```sh
curl -sS "$API/v1/messages" \
  -H "Authorization: Bearer $TOKEN" \
  -F account=1 \
  -F to=120363000000000000@g.us \
  -F type=voice \
  -F "file=@note.ogg;type=audio/ogg"
```

To send an audio file as a file instead (MP3, M4A and so on), use
`type=audio`.

### Multipart fields

| Field | Used by | Notes |
| --- | --- | --- |
| `to` | all | Required. |
| `type` | all | `text` (default), `image`, `video`, `audio` or `voice`. |
| `account` | all | Required only when several accounts are linked. |
| `text` | `text` | Required for text, not blank. Not allowed for other types. |
| `caption` | `image`, `video` | Optional. |
| `file` | `image`, `video`, `audio`, `voice` | Required and not empty. One file per message. |
| `idempotency_key` | all | Optional. |

Unknown fields are refused with `400`. Text messages take no file and no
caption; audio and voice messages take no text and no caption.

### Idempotency

Send an `idempotency_key` (up to 200 bytes, any text you choose) to make
retries safe. If the account already has a job with that key, the API
returns that job with `202` and queues nothing new. Use one key per message
you mean to send, for example an order number and an event name.

## Following a message

```sh
curl -sS "$API/v1/messages/3f2a9c1e5b7d40a8b6c2e9f1a0d4c7b3" \
  -H "Authorization: Bearer $TOKEN"
```

Answers `200` with the job, or `404 not_found`. Add `?account=1` to look in
one account only.

The job fields:

| Field | Meaning |
| --- | --- |
| `account` | The account that sends it. |
| `id` | The job id. |
| `to` | The chat, as a WhatsApp JID. |
| `type` | `text`, `image`, `video`, `audio` or `voice`. |
| `state` | See below. |
| `attempts` | Sends tried so far. |
| `message_id` | The WhatsApp message id, once there is one. |
| `error` | Why the last attempt failed, or `null`. |
| `failure` | Why a failed job failed: `rejected`, `retries_exhausted` or `outcome_unknown`; else `null`. |
| `created_at`, `updated_at` | Milliseconds since the Unix epoch. |
| `retry_at` | When the next retry may start, after a temporary failure. |
| `pacing` | Where the job stands in the pacing, and its modelled preparation. See [HTTP_API_PACING.md](HTTP_API_PACING.md#status). |

## Cancelling a message

```sh
curl -sS -X DELETE "$API/v1/messages/3f2a9c1e5b7d40a8b6c2e9f1a0d4c7b3" \
  -H "Authorization: Bearer $TOKEN"
```

A `queued` job is cancelled: `200` with the job, now `cancelled`. A job that
is `sending`, `sent`, `failed` or already `cancelled` answers `409` with the
job as it stands. An unknown id answers `404`. `?account=` works here too.

## The queue

```sh
curl -sS "$API/v1/queue" -H "Authorization: Bearer $TOKEN"
```

```json
{
  "limit": 500,
  "accounts": [
    {"account": "1", "queued": 12, "sending": 1, "connected": true}
  ]
}
```

`?account=1` shows one account; an unknown id answers `404 unknown_account`.

## Health and the API description

These two routes need no token.

```sh
curl -sS "$API/v1/health"
# {"status":"ok","version":"0.21.3"}

curl -sS "$API/swagger.json" -o zapfast-api.json
```

`/swagger.json` is an OpenAPI 3.0.3 document describing every route, field
and answer. To read it in a Swagger UI:

- Open [editor.swagger.io](https://editor.swagger.io), choose
  **File > Import URL** and enter `http://127.0.0.1:8765/swagger.json` (with
  your port if you changed it). This works because that route, and only that
  route, allows any origin; some browsers ask before a public page may reach
  `127.0.0.1`. Or choose **File > Import file** and pick the saved
  `zapfast-api.json`.
- Or run Swagger UI locally, for example with Docker:

  ```sh
  docker run --rm -p 8080:8080 -e SWAGGER_JSON_URL=http://127.0.0.1:8765/swagger.json swaggerapi/swagger-ui
  ```

  and open `http://localhost:8080`.

**Try it out** cannot reach the `/v1` routes from these pages, by design:
they send no CORS headers. Use the document to read the API and send
requests with curl or your program.

## States and retries

| State | Meaning |
| --- | --- |
| `queued` | Waiting its turn, its preparation, a limit, for the account to connect, or for a retry. Can be cancelled. |
| `sending` | Handed to WhatsApp. Can no longer be cancelled. |
| `sent` | WhatsApp accepted it. |
| `failed` | It was not sent, or the outcome is unknown. `error` says why. |
| `cancelled` | Cancelled before it was sent. |

`sent`, `failed` and `cancelled` are final.

Each account sends one job at a time, oldest first, paced (see
[Pacing](#pacing)), and only while it is connected. Jobs wait in `queued`
while the account is offline and go out when it reconnects, still within
the limits.

When WhatsApp refuses a send for a temporary reason (its rate limit, or no
connection before the message left), the job goes back to `queued` with a
`retry_at`. The waits are 30 seconds, then 60, 120 and 240 seconds, and the
intervals and quotas apply on top. The 5th failure is final
(`retries_exhausted`). A failure after which the message may have left is
final at once (`outcome_unknown`), as is any other (`rejected`).

A retry sends the same WhatsApp message again, under the same `message_id`,
so the chat does not get a second copy. If the file upload itself failed,
before there was a message, the next attempt uploads the file again.

## After a restart

The queue is stored in each account's archive, so queued jobs survive a
restart of ZapFast and go out when the account connects again.

A job that was `sending` when ZapFast stopped is never sent again on its own,
because WhatsApp may already have it. If the archive shows the message as
sent, the job becomes `sent`. Otherwise it becomes `failed`, with an error
saying the outcome is unknown and `failure: "outcome_unknown"`. Check the
chat, and queue it again if needed.

An uploaded file is deleted as soon as its job ends (sent, failed or cancelled). Final jobs stay queryable for 7 days, then they are removed.
After that, their ids answer `404`.

## Limits

| Limit | Value |
| --- | --- |
| Request body | 100 MiB (`413 too_large` above it). Up to 4 bodies are read at once; more wait their turn. |
| `text` or `caption` | 65536 bytes |
| `idempotency_key` | 200 bytes |
| Files per message | 1 |
| Queued plus sending jobs per account | 500 by default (`http_api_queue_limit`); `429 queue_full` above it |
| Files waiting to send per account | 1 GiB in total, for queued and sending jobs; `429 uploads_full` above it |
| Address | `127.0.0.1` by default (Settings > HTTP API > Address) |

## Accepted file types

The file type comes from the part's `Content-Type`. When the part has none,
or sends `application/octet-stream`, it is guessed from the file name.

| `type` | Accepted files |
| --- | --- |
| `image` | JPEG, PNG, WebP, BMP, TIFF |
| `video` | MP4 only |
| `audio` | MPEG/MP3, MP4/M4A, AAC, AMR, OGG |
| `voice` | OGG/Opus only |

Another file type is refused with `400 invalid_request`.

## Errors

Errors have this body:

```json
{"error": {"code": "queue_full", "message": "This account already has 500 messages waiting."}}
```

The `message` is for people; match on `code`.

| Status | `code` | When |
| --- | --- | --- |
| 400 | `invalid_request` | The body breaks a rule above, the destination or file type is not accepted, or several accounts are linked and `account` is missing. |
| 401 | `unauthorized` | The token is missing or wrong. |
| 404 | `unknown_account` | No linked account has that id. |
| 404 | `not_found` | No job has that id, or no such route. |
| 405 | `method_not_allowed` | The route exists but not with that method. |
| 409 | (none) | Cancel came too late; the body is the job. |
| 413 | `too_large` | The body is over 100 MiB or could not be read. |
| 415 | `unsupported_media_type` | The request is neither `application/json` nor `multipart/form-data`. |
| 429 | `queue_full` | The account's queue is at its limit. |
| 429 | `uploads_full` | The account's files waiting to send already take 1 GiB. |
| 500 | `storage` | The message could not be stored, or the account's archive could not be read. |
| 503 | `account_unavailable` | The account did not answer in time. Try again. |
