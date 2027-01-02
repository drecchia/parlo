# Call transcription: parity with the branch

Read from `origin/feat/call-transcription` at `eace485c069db051321a60813932408c259083e7` (2026-12-31). Built against `docs/specs/phase-5-6.md`, sections 2.5, 2.8, 2.10, 2.11, 4, 5, 7 and 10, with the feature `phase-6` of the SDK, for the API 0.1.0. Its stories pass in the host of `dev/p6-host` (`5b56fad2`). It has recorded no real call yet.

To see what to port again:

```
git diff eace485c069db051321a60813932408c259083e7 origin/feat/call-transcription -- docs/CALL-TRANSCRIPTION.md src/call_transcription.rs src/call_transcription src/archive/call_transcriptions.rs src/backend/worker/call_transcription.rs src/app/call_transcription.rs src/ui/settings/call_transcription.rs
```

## Where each file of the branch goes

| File of the branch | Here |
|---|---|
| `src/call_transcription.rs` | `core/src/lib.rs`: `Channels`, `State`, `Record`, the constants. `Config` is the manifest's settings; commands, events and actions are deliveries |
| `src/call_transcription/recorder.rs` | the tap and its queue are the host's. `core/src/sound.rs`: `Timeline`. `core/src/ogg_opus.rs`: the writer, `duration` as `Length`, `split` as `Cutter` |
| `src/call_transcription/store.rs` | `core/src/store.rs`: paths, `Meta`, the transcript, the listing |
| `src/call_transcription/provider.rs` | `llm.transcribe`. `core/src/texts.rs`: the reasons |
| `src/call_transcription/window.rs` | `preview` in `core/src/view.rs`. `record_for`, which finds a call's entry, is the host's rule of the call's identity |
| `src/call_transcription/ui.rs` | `core/src/view.rs`. The drawing, the player and the strip's mark are the host's |
| `src/backend/worker/call_transcription.rs` | `core/src/plugin/recordings.rs` and `transcripts.rs` |
| `src/archive/call_transcriptions.rs` | records of the call |
| `src/app/call_transcription.rs` | `core/src/plugin.rs`; the migration of settings is the host's |
| `src/ui/settings/call_transcription.rs` | `parlo-plugin.toml`; the notes about providers are the host's |
| `src/call_transcription/i18n.rs`, `assets/call-transcription/i18n/` | `i18n/` |
| `docs/CALL-TRANSCRIPTION.md` | the behaviours below |
| `src/app.rs`, `src/archive.rs`, `src/backend.rs`, `src/backend/worker.rs`, `src/backend/worker/calls.rs`, `src/calls.rs`, `src/demo.rs`, `src/lib.rs`, `src/model.rs`, `src/settings.rs`, `src/ui/*.rs`, `build.rs`, `Cargo.toml` | insertion points and the demo; nothing to port |

## Behaviours

"Proof" is a test of `core/`: `sound`, `ogg_opus`, `store`, `view`, `lib` are the unit tests beside those files, `stories` is `core/tests/stories.rs`, which also ends the instance at every call. **Host**: a rule or a drawing of the host, and nothing here proves it. **Changed**: a user can notice.

### What is recorded

| Behaviour | Carried by | Proof |
|---|---|---|
| Off by default; off, a call's sound is not touched. **Changed** in 0.0.3: the switch is the plugin's own, and `enabled` is gone | `calls:audio` | manifest; Host |
| Turning it on shows the warning about consent and the law, with "I understand, turn it on" and "Cancel". **Changed**: the host's words, each time | host (gap 9) | Host |
| The two sides of a call that runs on this computer; voice only, never video | `calls.audio` | Host |
| Not a call answered on the phone, nor one set up before recording was on, nor one by link | `call.changed`: `audio`, `link`, `chat` | `stories` `calls_that_cannot_be_recorded_…` |
| Turned off during a call, that call is recorded to its end | `when` is judged at setup (gap 10) | Host |
| Group calls as any other | core | `stories` |
| A call that ends while the plugin still starts is recorded | host: its sound waits 10 s more | story `short` |
| While muted, our side is silence | host, before the queue | Host |
| The call never waits for the recorder; what does not fit is lost. **Changed**: 30 s fit, today about 15 s | host | Host |
| A side that is quiet, late or lost frames is filled with silence, so both stay together. **Changed**: losses under 300 ms too, by the frames' numbers | core | `sound` |
| Mono mixes and clips; stereo has us on the left | core | `sound`, `ogg_opus` |
| Ogg Opus, 16 kHz, 24 kbit/s mono and 32 kbit/s stereo | core, with an encoder in Rust (`opus-pure`) in place of libopus | `ogg_opus` `a_recording_is_ogg_opus_…` |
| A crash loses at most a second. **Changed**: also while one side gives no sound; on the branch it could then be two | core, a page of 400 ms and 400 ms of waiting for a late side; `files.create` | `ogg_opus` `a_crash_loses_…`, story `failed`; the disk Host |
| A computer that sleeps during a call. **New**: more than a minute without a sound of either side is left out, as a pause is, and not written as silence | core | `sound` `a_computer_that_slept_…` |
| A recording that cannot be made is said in a notice. **Changed**: one that fails in the middle is said at once and its mark goes; today only after the call | core, `ui.toast` | `stories` `a_full_disk_…` |
| An empty recording: "Nothing was recorded" | core | `stories` `a_call_without_a_sound_…` |

### On the call's screen

| Behaviour | Carried by | Proof |
|---|---|---|
| "Recording for transcription" with a red dot and Pause; "Recording paused" with Resume | `call-band` | `stories` `a_paused_stretch_…`; the drawing Host |
| "● Recording" in the call strip while Parlo shows something else. **Changed**: the host's own mark, there while anyone listens | host | Host |
| A paused stretch is left out of the file | `calls.pause`, the flag of a frame | `sound` `a_pause_leaves_…`, `stories` |

### The folder

| Behaviour | Carried by | Proof |
|---|---|---|
| `Parlo calls` in Documents, or in the home folder; Open folder, Change…, Use default | `folder@1` | Host |
| `account-<id>/<chat>/<date>_<time>_<call id>` with `.ogg`, `.json` and `.md`, the call's start in local time. **Changed**: a dot in a call's id becomes `_` | core | `store` `the_layout_…` |
| What the `.json` has, the same names and values, so either Parlo reads the other's | core | `store` `the_details_of_an_older_call_…` |
| The `.md`: contact, date and length, then the text | core | `store` `the_transcript_is_…` |
| Nothing in the folder is ever deleted. **Changed**: the parts sent to the provider are no files any more, so nothing of them is ever there. Parts an older Parlo left stay, and are not listed | `media.create` | `stories` `a_call_is_transcribed_…`, `a_recording_an_older_…` |
| Another folder is chosen: the older recordings. **Changed**: they are still listed and opened; today only the chosen folder's are | the setting keeps the earlier folders (gap 11) | `stories` `a_chats_calls_…` |

### The transcript

| Behaviour | Carried by | Proof |
|---|---|---|
| "Transcribe recordings" is off by default | setting `transcribe` | manifest, `stories` `nothing_offers_…` |
| With it off, nothing is sent; the call is listed with "No transcript" | core | `stories` `a_call_is_recorded_and_nothing_…` |
| Once the call ends, the recording goes to the chosen provider | `llm.transcribe` | `stories` `a_call_is_transcribed_…` |
| Parts of ten minutes, their texts joined by a blank line; five minutes for each; a part where nobody speaks is no failure | core; the host's `detail.empty` | `stories` `a_long_recording_…` |
| What is left at the end and is shorter than a second goes with the last part. **New**: today it is a part of its own, which providers refuse | core | `ogg_opus` `a_long_recording_is_cut_…` |
| Empty model: `whisper-1` | core | `stories` |
| A failure shows the reason and "Try again". **Changed**: finished parts are not sent again, unless another provider or model is chosen; an HTTP failure has the host's words | core | `stories` `a_long_recording_…`, `another_provider_…` |
| No provider, a removed one, no key, a key for another endpoint, a locked keyring: each says what to do. **Changed**: "Choose one in Settings.", without the section's name | core, the host's codes | `stories` `another_provider_…`, `view` |
| Several transcriptions at once. **Changed**: three at most, since each holds a part in memory | core | not tested |
| The file name the provider gets. **Changed**: `audio.ogg`; today it has the date and the call's id | host | Host |
| "The recording is no longer in its folder" | core | `stories` `a_recording_that_went_…` |
| A call cut off by closing Parlo is picked up at the next start: transcribed, or kept as a recording with transcription off. **Changed**: also while recording is off, as a recording; today it stayed "Transcribing…" | `app.started`; core | `stories` `what_a_kill_…`, `parts_that_were_…`, `a_call_cut_off_…` |
| The plugin fails during a call. **New**: the call goes on in a second file, `<stem>.2.ogg`, of the same call. An older Parlo does not show that file | gap 4; core | `stories` `a_call_goes_on_…` |
| Each account has its own folder and records | core | `store`; two accounts Host |

### Seeing it

| Behaviour | Carried by | Proof |
|---|---|---|
| A band under the call in the chat and under its row on the Calls page: "Call transcript" with "Transcribing…", the first 140 characters, the reason, or "Not transcribed" with "Transcribe" | `message-band`, keyed by the call | `view`, `stories`; the drawing Host |
| It follows the call when the phone's own message replaces its entry | host (gap 5) | Host |
| "Nobody was heard on the recording." | core | `view` |
| "Try again" and "Transcribe" only while transcription is on; without it a recording alone has no band | core, redrawn at `settings.changed` | `stories` `nothing_offers_…` |
| "Open transcript" in the system's app. **New**: a notice when the file is gone | `files.open-external` | `stories` `a_recording_that_went_…` |
| "Recorded calls" in the chat's menu, while recording is on or when the chat has some. **Changed**: not for channels and broadcast lists, which have no calls | `chat-menu`: the `*` tree with `when`, and one of the chat | `view` `the_menu_…`, `stories` |
| The list: newest first, with the direction, the moment, the length and what is missing; empty: "No recorded calls with this chat yet." | `dialog`, `List` | `view` `the_list_…`, `stories` `a_chats_calls_…` |
| A call that is up is listed as "Recording". **Changed**: today "Transcribing…" | core | `view` |
| The length. **Changed**: `1:05`; today "1 min 5 s" | host, `{ seconds }` | Host |
| Play and Pause, in Parlo's own player; it stops when the list closes | `AudioPlayer` | Host |
| "Save a copy" where the user chooses, with the file's name proposed | `files.save-as` | `stories` `a_chats_calls_…` |
| The list is read from the folder, so it outlives the archive and has calls copied in from elsewhere | core | `stories` `a_chats_calls_…` |
| It grows with its calls up to 60% of the window, then scrolls | host, `List` | Host |
| A list over the host's limit. **New**: the newest calls, and a line that says so | core | `stories` `a_list_too_long_…` |
| Clearing a chat. **Changed**: its calls' bands and records go; today they stayed. The files and the list stay (spec, 8.10), and what was being transcribed is finished in the folder only | host, S8; core | `stories` `a_cleared_chat_…`, `a_chat_that_is_removed_…` |
| Locked chats | host, S5 | Host |

### Settings

| Behaviour | Carried by | Proof |
|---|---|---|
| "Record calls", "Folder for recordings", "Audio channels" (mono, stereo), "Transcribe recordings", "Provider", "Model", with their explanations | manifest | manifest |
| The note that there is no provider, that one was removed, or that its key is missing, with a way to Settings > Providers | `provider` | Host |
| The note that the endpoint and key from before Settings > Providers were not carried over. **Changed**: gone; the host's note says that no provider is chosen | host | Host |
| The section's name, "Audio transcription". **Changed**: the plugin's, "Call transcription" | manifest | manifest |

### Texts

Every text is in `i18n/pt-BR.json`; `view` checks each one, and that none is left over. The other 18 languages have the 37 texts the branch translates, as the other plugins do; these 18 read in English there:

- Call transcription
- No provider is chosen for call transcription. Choose one in Settings.
- Only the newest {count} calls are shown. The others are in the folder.
- Records the calls you answer or make on this computer and, if you want, turns them into text through a provider you choose.
- Save a copy of part {number}
- The encoder could not start
- The folder for recordings can't be used. Choose another in Settings.
- The provider's transcription model. Empty uses whisper-1.
- The recording could not be encoded
- The recording could not be read
- The recording could not be written
- The recording could not be written to its folder
- The recording is empty
- The recording is not Opus
- The transcript could not be saved in the folder
- The transcript is no longer in its folder
- The transcription response was not understood
- Transcription request failed

Of the branch's texts these have no place here: the warning and its two buttons, "Could not save the recording: {error}", "No providers yet…", "Choose a provider…", "Call transcription now uses…", "The chosen provider was removed…", "Removed provider", "Choose a provider", "Open Providers", and "Empty uses the provider's default.", which was wrong: it is `whisper-1`.

## Gaps

The numbers are those of section 5 of the spec. All are closed by a name or a rule there, and used here:

1 a frame, `Frame` and `Frames`; 2 mute and the first words, host; 3 `call.changed`; 4 a second file of the same call; 5 the call owns records and trees; 6 `app.started`; 7 the key of `call-band`; 8 `calls.pause`; 9 the notice, host; 10 judged at setup, host; 11 `folder@1`; 12 `host.info`; 13 `files.open`, `media.open`, `media.create`; 14 `at` and `seconds` in a label; 15 `files.save-as`; 16 adoption, below; 17 `verbatim`.

Found while writing it, and agreed with the host's side:

- 18 `llm.transcribe` answers an error for an empty text. It gets `detail: { "empty": true }`, which this plugin takes as a part where nobody spoke.
- 19 `*` in the `path` of `file` and `saves` of a story, since a recording's name has the date.

## Records and what they are for

| Record | Of | Value |
|---|---|---|
| `call` | the call | `began` (seconds), `from-me`, `state`, `root`, `stem`, `audio` (the files, in order), `seconds`, `text`, `error` (a label), `parts` (`provider`, `model`, `texts` so far), `undrawn` (the band is still to be set) |
| `paused` | the call | `true` while the user paused its recording |

The `.json` is written before the record, so the record is never ahead of the folder. A call with no record is finished in the folder alone: its chat was cleared, or an older Parlo was killed while it recorded.

## Adoption

Recording is not turned on by the adoption: the host shows its notice after the consent, and only the user's answer there turns it on. The plugin never goes by the setting: it records only a call whose event says `audio`, and only once `calls.audio` gave its sound, before it writes anything (`stories` `calls_that_cannot_be_recorded_…`).

The host moves the settings and hands over the rows; `core/src/plugin/adopt.rs` files them after `ready`. Proof: `stories` `the_calls_from_before_…`, cut at every call.

| Old | New |
|---|---|
| settings `call_transcription`: `enabled` (since 0.0.3 whether the plugin is on), `transcribe`, `folder`, `channels`, `model` | the settings of the same names; the folder is granted, and an absent one is the default |
| `call_transcription.llm_provider` | `provider` |
| `call_transcription.provider`, `base_url`, from before Settings > Providers | not taken over, as on the branch; the user picks a provider |
| a row of `call_transcriptions` | item `call-transcription.calls`: `{ call: {account, chat, call}, at (milliseconds), from-me, state, text?, error?, file?: {root, path} }`. `file` is left out when the recording is in no granted folder: then its preview is shown, and "Open transcript" says that the file is not there |
| column `updated_at` | not taken over: never shown |
| keyring `call-transcription-api-key` | the host's to delete; the branch deletes it at its first start |
| the folder | stays as it is, and is read in place |

A record made since is not replaced. A row that is not understood or too large is said with `skipped`, and the host keeps where it was. One that was being transcribed is kept as a recording, since nothing is sent while recording is off; once it is on, its band offers "Transcribe". **Changed**: on the branch it went on by itself.

## Stories

`tests/*.toml`: recording alone and "Transcribe" later; a call over before the plugin started; a call, its transcript, an empty call and a cleared chat; Parlo closed during a call; the plugin failing during one; a long recording an older Parlo left; failures and "Try again"; a pause; the list with older calls; off, by link, and turned on or off during a call. The kill at every step is in `core/tests/stories.rs`.

## For the trial

What no test shows. A person does these on a candidate build, on a copy of a profile that used the branch, then on a fresh one.

- [ ] A real call in each direction, one of a group and one with video: both sides are heard, together, in mono and in stereo.
- [ ] A call of more than an hour: sound, memory and processor time of the plugin, and the parts at a real provider.
- [ ] Muting ourselves, pausing and going on, with the screen of the call and the strip.
- [ ] The notice, each time recording is turned on.
- [ ] A call answered on the phone, one by link, and one that begins before recording is on.
- [ ] Closing Parlo, and killing it, during a call.
- [ ] The band in the chat and on the Calls page, before and after the phone's own message for the call comes.
- [ ] The list: play, a second player at the same time, save a copy, open the transcript, with the keyboard and a screen reader.
- [ ] A folder on a drive that is taken away, and another folder chosen.
- [ ] Two accounts.
- [ ] Light and dark themes, Portuguese, and a language written from right to left.
- [ ] What the branch recorded: its settings, bands, transcripts and list.
