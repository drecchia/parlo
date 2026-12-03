# Parlo call transcription

Parlo can record the voice of the WhatsApp calls you answer or make on this
computer and, if you also turn transcription on, send each recording to a
transcription provider of your choice once the call ends. Recording works on
its own; transcription needs recording. The audio and its transcript are kept
together in a folder you pick, and a short preview of the transcript shows
under the call in the chat and on the Calls page. Both are off by default.

Recording a call records other people's voices. Before turning it on, Parlo
shows a warning: tell everyone on the call and ask for their consent first.
In many places (Brazil's LGPD among them) keeping someone's voice, or sending
it to another company, needs a lawful reason. Parlo does not tell the other
people on the call that it is recording.

## Settings

Settings, Audio transcription (the same on Linux, Windows and macOS). Every
label and text of the section is translated into each language Parlo offers.

| Setting | Key in `settings.json` (`call_transcription`) | Default | Effect |
| --- | --- | --- | --- |
| Record calls | `enabled` | off | Turning it on asks for the confirmation above first. Applies from the next call that connects. Records into the folder; nothing is sent anywhere. |
| Folder for recordings | `folder` | `Parlo calls` in the Documents folder (the home folder without one) | Where the audio, the transcript and the call's details are written. Open folder, Change… and Use default. |
| Audio channels | `channels` | `mono` | `mono` mixes both sides. `stereo` puts you on the left channel and everyone else on the right. |
| Transcribe recordings | `transcribe` | off | Sends each recording to the provider when its call ends. Only in effect while Record calls is on: the switch is off and greyed out without it. |
| Provider | `provider` | `openai` | `openai`, `grok` or `gemini`; each takes the OpenAI-compatible `POST /audio/transcriptions` API. |
| Endpoint | `base_url` | empty | Empty uses the provider's default (`https://api.openai.com/v1`, `https://api.x.ai/v1`, `https://generativelanguage.googleapis.com/v1beta/openai`). HTTPS only, or HTTP to this computer (`localhost`, `127.0.0.1`, `::1`), so a local server such as a Whisper container keeps the audio here. |
| Model | `model` | empty | Empty uses `whisper-1`. |
| API key | none | none | Stored in the OS keyring (service `rocks.zapfast.ZapFast`, identity `call-transcription-api-key`), apart from every other key, never in settings or logs. |

## During a call

When a call becomes active with recording on, a pill at the top of the call
screen says **Recording for transcription** with a **Pause** button
(**Resume** to go on); the call strip shown while you browse chats says
**● Recording**. A paused stretch is left out of the file, not filled with
silence. While you are muted, your side is recorded as silence. Every linked
account records its own calls into its own folder.

How it works: when the call's audio starts (`src/calls.rs`), the microphone
and speaker channels between fastframe-audio and the library's call engine
pass through `call_transcription::recorder::tap`, which forwards every frame
unchanged and offers a copy to the recorder without ever waiting. If the
recorder falls behind, it loses frames; the call never does. When recording
is off, the tap hands the call its own channels back untouched. The recorder
lines the two sides up on one clock, fills a side that goes quiet with
silence, and encodes 16 kHz Opus in Ogg (24 kbit/s mono, 32 kbit/s stereo,
about 11 MB an hour in mono).

## After the call

With transcription off, the recording, its `.json` (state `recorded`) and
nothing else stay in the folder, and the call is listed under Recorded calls
with "No transcript". Turning transcription on later offers **Transcribe**
under those calls' entries; nothing is sent until it is clicked.

With transcription on, when the call ends, the worker sends the recording to the provider in the
background. A recording longer than ten minutes is cut into ten-minute parts
(`<stem>.part-NN.ogg`, removed once sent) to stay under providers' size
limits; their texts are joined. The transcript is then written beside the
audio and kept in the account's archive, so the call's bubble and its row on
the Calls page show **Call transcript** with a preview and **Open transcript**,
which opens the `.md` file in the system's default app. A failure shows the
reason and **Try again** (`Command::CallTranscription(Retry)`, by chat and call
id). A call cut short by quitting Parlo is picked up at the next start:
transcribed with transcription on, kept as a recording otherwise.

## Recorded calls

A chat's context menu in the chat list has **Recorded calls** (shown while
recording is on, or when the chat has recorded calls). It lists the calls
with that contact found in the folder, newest first, with date, time and
length, and for each:

- **Play**, in Parlo's own player (the one voice messages use).
- **Save a copy** of the audio where you choose.
- **Open transcript**, when there is one, in the system's default app.

The list is read from the folder, not the archive, so it survives restarts,
reinstalls and a new archive, and shows calls copied in from elsewhere.

## Folder layout

```
<folder>/
  account-<account id>/
    <chat id, made safe for file names>/
      2026-12-03_14-05-09_<call id>.ogg    the audio (Ogg Opus)
      2026-12-03_14-05-09_<call id>.json   the call's details
      2026-12-03_14-05-09_<call id>.md     the transcript
```

The date and time are the call's start in local time. The `.json` holds
`version`, `chat`, `call_id`, `began` (Unix seconds), `from_me`, `video`,
`group`, `duration` (seconds), `state` (`recording`, `recorded`,
`transcribing`, `done` or `failed`), `error` and `contact` (the name shown at the time). The `.md`
starts with a short header (contact, date and time, length) and then the
text. Nothing else is written; Parlo deletes nothing in this folder except
the temporary parts.

## Network access

Only the provider's endpoint, after each call, with the audio and the model
name, authenticated with the saved key. Nothing is sent while transcription
is off (recording alone stays on this computer), and nothing is sent
anywhere else. The logs name the call id and the
outcome, never the audio, the text, phone numbers or the key.

## Limitations

- Only calls whose audio runs on this computer can be recorded. A call
  answered on the phone never passes through Parlo.
- Call links are not recorded. Group calls are recorded like any other call
  that runs here, mixed as the library mixes them.
- Video is never recorded, only the voice.
- Turning recording on during a call does not record that call, and turning
  it off during a call lets that call's recording finish (Pause stops it at
  once).
- Not every provider accepts stereo, or tells the speakers apart in it. Mono
  works everywhere.
- The transcript is only as good as the provider's model; it does not name
  speakers.
- The provider keeps whatever its own policy says it keeps.

## Code

- `src/call_transcription.rs`: settings, records, commands, events and actions.
- `src/call_transcription/recorder.rs`: the tap, the aligned two-sided
  recording, Ogg Opus writing, length and splitting.
- `src/call_transcription/provider.rs`: the HTTP request and the keyring.
- `src/call_transcription/store.rs`: the folder layout, `.json` and `.md`, listing.
- `src/call_transcription/window.rs`, `ui.rs`, `src/app/call_transcription.rs`,
  `src/ui/settings/call_transcription.rs`: the window.
- `src/backend/worker/call_transcription.rs`: the worker side.
- `src/archive/call_transcriptions.rs`: the archive table.
- `src/call_transcription/i18n.rs` and `assets/call-transcription/i18n/`: the
  feature's own catalogs, kept apart from `assets/i18n/` so upstream's
  regenerated catalogs never conflict with them.
