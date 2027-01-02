# HTTP API: parity with the branch

Read from `origin/feat/http-api` at `d176ad99456c800fcaef50cb1e2e776107913c7f` (2026-12-31). Built against `docs/specs/phase-5-6.md` and the SDK of `dev/p6-host`. Its stories pass in that host; nobody has used it on a linked account. The built component was also run in a small Wasmtime host made for that: six photos at once, one of 90 MiB, came through whole with 60 MiB of memory. [`GUIDE.md`](GUIDE.md) is a draft of the page for users, in place of `docs/HTTP_API.md`.

To see what to port again later:

```
git diff d176ad99456c800fcaef50cb1e2e776107913c7f origin/feat/http-api -- docs/HTTP_API.md docs/HTTP_API_PACING.md src/http_api.rs src/http_api src/archive/http_queue.rs src/archive/http_pacing.rs src/backend/worker/http_queue.rs src/ui/settings/http_api.rs
```

## Where each file of the branch goes

| File of the branch | Here |
|---|---|
| `src/http_api/server.rs` | `core/src/plugin/routes.rs`: the routes, `pick`, `candidates`, `parameter`. `core/src/form.rs`: `Posted`, `Form`, `check`. `core/src/plugin/body.rs`: `post_message`, `read_form`, as the bytes come. `core/src/answer.rs`: the answers and their words. The listener, the token and the size of a body are the host's |
| `src/http_api/multipart.rs` | `core/src/multipart.rs`, which reads a body in pieces, with the same tests |
| `src/http_api/swagger.json` | `core/src/swagger.json` |
| `src/http_api/token.rs` | the host's listener page and keyring |
| `src/http_api.rs` | `core/src/job.rs`: `State`, `Failure`, `Pacing`, `Job`. `Service` and `pacing_setting` are the host's |
| `src/backend/worker/http_queue.rs` | `core/src/plugin/queue.rs`: `enqueue`, `take_back`, `look_up`, `count`, what is left at a start. Reserving, sending, retries, uploads and the settling after a kill are the host's ticket |
| `src/archive/http_queue.rs` | records `job/<id>` and `key/<idempotency key>` of the account |
| `src/archive/http_pacing.rs`, `crates/send-pacing` | the host's ledger |
| `src/ui/settings/http_api.rs` | the host's page of the listener; `queue-limit` in `parlo-plugin.toml` |
| `docs/HTTP_API_PACING.md` | the host's page and the text of `swagger.json` |

## The contract, as recorded

`core/tests/contract/answers.json` holds 154 requests with the status, the headers and the body of each answer. They were recorded by running `server.rs` and `multipart.rs` of the branch, unchanged but for one line of the log, in front of a worker with the rules of `enqueue_http_job` and `cancel_http_job`. `core/tests/contract.rs` asks the plugin the same: whole and in small pieces, with ends it heard of and ends it has to ask for. `tests/contract-one.toml` and `tests/contract-two.toml` put 98 of them to the door of the real host, which has the token, the public routes and the refusals; the others need older jobs, bytes a story cannot write, or very long texts. `contract/swagger-of-the-branch.json` is the older description; a test compares the new one with it, name by name.

In the tables, "contract" is that test; the other names are in `core/tests/stories.rs`, or beside the code they test. "Host" is a rule the host keeps, which no test here can show.

## The listener

| Behaviour of the branch | Now | Tested |
|---|---|---|
| Off by default; on, off, address, port, status, token and its two buttons in Settings | Host: `[[contributes."listeners@1"]]`, port 8765 | - |
| `127.0.0.1` until the user types another address; the warning for another one | Host | - |
| 401 with `WWW-Authenticate: Bearer` without the right token, also for a path that is not there | Host, in the words of `refusal` | `the_host_is_told_to_refuse_in_the_same_words` |
| `GET /v1/health` and `GET /swagger.json` need no token; slashes at both ends do not matter | Host, `public`; `route` | contract |
| `/swagger.json` lets any origin read it, the other routes none | `answer::swagger` | contract |
| A body over 100 MiB: 413 `too_large` | Host, `body-max` and `refusal` | the same words |
| Four bodies read at once, more wait | `UPLOADS_AT_ONCE` | `four_bodies_are_read_at_once` |
| The demo never listens | Host | - |
| **New**: 403 `forbidden` for a wrong `Host` or `Origin`; 503 `account_unavailable` under the app lock, unless the user allowed it | Host | - |

## Requests

| Behaviour of the branch | Now | Tested |
|---|---|---|
| Routes, 404 and 405 | `route` | contract |
| JSON for a text, a form for anything; unknown fields refused; each rule and its words | `check`, `Form` | contract |
| The type of a file from its part, else from its name; which types each kind takes | `Upload::named`, `Kind::takes` | contract |
| Numbers with or without `+`, ids of people, privacy ids and groups; the answer has the canonical id | `destination`, then `chats.lookup-phone` | contract, `numbers_and_ids_of_people…` |
| One account may be left out, with several it is named | `pick` | contract |
| A known key gives its job with 202, whatever else is asked, also when the queue is full; keys are of one account | `enqueue` | contract, `accounts_have_a_queue_and_keys_of_their_own` |
| 429 `queue_full` at the limit, 429 `uploads_full` past 1 GiB that waits | `enqueue`; the host's own limits say the same | contract, `a_full_host_refuses_and_keeps_nothing` |
| 500 `storage`, 503 `account_unavailable` | `Refused::of` | `an_account_that_cannot_be_read…` |
| Nothing is fetched from an address | No capability for it | - |

## Jobs

| Behaviour of the branch | Now | Tested |
|---|---|---|
| Fields of a job, `pacing` and its null parts | `Shown`, `Standing::of` | contract |
| One at a time for each account, oldest first, only while connected | Host; a job goes to it as soon as it is stored | `one_that_waits_is_not_overtaken` |
| Preparation, intervals, quotas, rest, clock set back | Host, with the settings, profile, seed and past sends of the branch | - |
| Temporary failures are tried again with the same message id, five times, then `retries_exhausted` | Host, `retry: true` | contract, for the answer |
| Refused for good is `rejected`; what may have left is `outcome_unknown` and never repeated | Host; `Standing::of` | contract, `a_send_cut_on_its_way…` |
| Cancelling: 200 while queued, 409 with the job after | `take_back`, `outbox.withdraw` | contract, `cancelling_holds_wherever_it_was_cut` |
| An upload goes when its job ends | Host: the ticket has it, the record gives it up at once | `a_photo_goes_with_its_caption_and_is_kept_once` |
| Queued jobs survive a restart; one left `sending` is settled by the archive | Host; `look_again` finds what ended meanwhile | `a_send_cut_on_its_way…` |
| A voice message is decoded, levelled and encoded again, with its waveform | Host, since none is given | - |
| Looked up for seven days, then 404, and the key is free again | `KEEP_MS` | `jobs_are_forgotten_after_seven_days…` |
| Unlinking the account deletes its queue | Host, records of the account | `an_unlinked_account_leaves_nothing_behind` |
| The log names jobs by their id only | `note` | every story, in the small host |

## A crash, and a client that leaves

Section 7 of the spec. Each call the plugin makes is a point where it was ended: by a trap, by a kill of Parlo, or by the client leaving.

- `a_repeated_request_sends_once_wherever_it_was_cut`: a text and a photo, asked for again with the same key, before or after the first one left.
- `a_request_nobody_repeats_goes_at_most_once`: and once when it was stored, also when it is cut a second time.
- `a_client_that_leaves_does_not_lose_what_was_stored`, `what_was_stored_unheard_goes_too`, `a_client_that_leaves_ends_nobody_elses_request`.
- `nothing_is_sent_again_once_the_host_forgot_it`: the host forgets a token seven days after its send ended. A job that is older and was never answered for becomes `outcome_unknown` instead of being sent.
- `older_jobs_go_on_once_with_their_ids_and_keys`: the switch from the branch, cut at every call.

## What changes for clients

1. **After WhatsApp refuses a send for its rate, the queue waits for the user** (`a_refusal_for_the_rate_waits_for_the_user`). The job stays `queued`, `pacing.blocked_by` is `rate_refused`, `retry_at` is null. Before, it was tried again by itself, up to five times.
2. **`pacing.blocked_by` has four new names**: `rate_refused`, `paused`, `plugin_cap`, `cold_chats`. `pacing.unpaced` is there, and true, only when the user switched the pace off.
3. **A message a check stops**, such as the tone guard's, is `failed`, `rejected`, "Held by a check in Parlo."
4. **A number with no chat here is first checked with WhatsApp.** One that is not there, and a locked chat, is `failed`, `rejected`, "This number is not on WhatsApp."
5. **What can be refused at once is.** The 202 for a blocked contact already says `failed`; before it said `queued`, and the next request `failed`.
6. **A JSON body is at most 4 MiB**, 400 past it. The longest text needs less than a tenth of that; a plugin has 64 MiB of memory.
7. **The limit of the queue is at most 1000**, the host's own for a plugin. It now has a control in Settings.
8. **Clearing a chat cancels its messages** that did not leave yet. Its keys stay, so a repeated request sends nothing.
9. **Turning the plugin off cancels what waits**, and nothing older goes when it is on again (`turned_off_and_on_again…`). **Changed** in 0.0.3: the listener has no switch of its own. It opens when the user turns the plugin on. Who had it closed finds the plugin off after the update, with what waits kept.
10. `error` is in Parlo's words where it has some. Texts for people say Parlo, no longer ZapFast; every name a program matches is as it was. `version` is Parlo's.

A client that hangs up in the moment between its message being stored and handed over leaves it here until the next request to that account, the next change of a send, or the next start of Parlo. Then it goes.

## What is stored

Records of the account, which go with it: `job/<id>` has the destination, the kind, the key, the time and, once it is over, how it ended. The text and the file are in it only until the host has the send. `key/<idempotency key>` has the job's id. They belong to no chat, or clearing one would let a repeated request send again. A record of the app, `turned-on`, counts how often the plugin was turned on.

## Adoption

The host makes a send of each older job, with the job's id as its token, in one step with the settings and only once the user allowed the plugin: one never tried, or surely refused, goes on waiting; one that may have left, or waited for more than seven days, is `unknown`; one that ended stays as it ended. One the user chose not to send is `cancelled`, and one to a chat outside the plugin's scope is `failed`. The plugin sends none of them. It reads how they stand, and files their ids and keys.

`legacy.read { item: "http-api.jobs", account? }`, rows `{ account, id, chat, type, key?, created-at }`, oldest first. The name is not in the spec; it was agreed with the host's owner. After the switch the plugin reads the rows of every account and ends with `legacy.finish`. Besides that it reads those of one account **before it answers the first request for it**: a program that repeats an older key right after the switch would otherwise get a second message beside the one that waits (`an_older_key_is_known_from_the_first_request`). While that cannot be read, the answer is 503.

Older jobs that wait count in `GET /v1/queue` and for the limit, and can be cancelled (`older_jobs_that_wait_fill_the_queue_and_can_be_cancelled`). `http_api_queue_limit` becomes `queue-limit`, at most 1000. The listener's address, port and token, the pace and the ledger are the host's.

## Where the spec was silent

- **`outbox.send` has no `cause`.** With the request's id as cause the send would be "awaited", and withdrawn once the 202 is out.
- **Calls belong to the delivery whose task makes them.** The host ends those of a client that left, so the core says for whom each call is, and the guest makes it there.
- **A body is read to its end also when it is refused before**, so that a client that still writes gets the answer.
- **An account nobody linked yet** has its archive closed. It counts as an empty queue, so that it does not turn every answer into 503.
- **`error` of a job that waits for another try** needs the host to keep the last error on a part that is `waiting`; agreed with its owner.

## Stories

`parlo plugin test` plays all of `tests/*.toml`.

| Story | Shows |
|---|---|
| `text.toml` | health, a text queued, followed, sent, asked again, forgotten after a week |
| `photo-cut-after-batch.toml`, `photo-cut-after-send.toml` | section 7, points 2 and 3, and a trap while it is looked up |
| `rate-refused.toml` | the queue waits for the user, over a restart |
| `cancelled.toml`, `failed.toml`, `refused.toml`, `full.toml`, `accounts.toml` | the other answers |
| `contract-one.toml`, `contract-two.toml` | the recorded answers, written by `contract.rs` |

After time passes, a story waits for what left (`outgoing`, `tickets`) before it asks: `asks` looks once, and the send may still be on its way.

A message held by the check of another plugin, one under way when Parlo was killed, and the switch from the branch are only in the native tests here.

## For the trial

What no test shows. A person does these on a candidate build.

- [ ] A script that used the branch, unchanged but for its token if it was not taken over: a text, a photo, a video, an audio file and a voice message, to a person and to a group.
- [ ] The queue and the finished jobs of the branch after the switch: ids, keys, and nothing sent twice.
- [ ] An upload of 100 MiB, one byte more, four at once, and a client that hangs up in the middle.
- [ ] Parlo killed while the queue waits, while one prepares and while one is on its way.
- [ ] The app lock closed, with and without the user's consent for the listener.
- [ ] `swagger.json` in editor.swagger.io.
- [ ] The tone guard on, and a message it stops.
- [ ] The pace switched off and on.
